//! `cargo xtask conformance xsdtests` and `xsdtests11`: the W3C XML Schema Test Suite against XmlCraft's schema engine, with the
//! ratchets of `xtask/baselines/xsdtests.txt` and `xtask/baselines/xsdtests11.txt`.
//!
//! - `xsdtests` is the 2007 release for XML Schema 1.0, as the W3C publishes it.
//! - `xsdtests11` is the suite as it is kept since (GitHub `w3c/xsdtests`, one pinned commit), which has the XML Schema 1.1 tests and
//!   is run as an XSD 1.1 processor. Its `version` tokens (`common/xsts.xsd`, the type `version-info`) say which tests apply: on a test
//!   set, group or test the tokens are joined by *or* (the test applies when the processor supports any of them; no tokens, always), on
//!   an `expected` by *and* (the verdict is the one for a processor that supports all of them). The tokens this processor supports are
//!   [`XSD11_TOKENS`].
//!
//! A *test group* has a schema (one or more schema documents) and instances. A schema test passes when the schema has no error exactly
//! when the suite says it is valid; an instance test passes when the instance has no error against the schema exactly when the suite says
//! it is valid. Only tests the working group has *accepted* (in `xsdtests11` also those it has marked *stable*) are run; those with
//! other verdicts than valid and invalid are skipped.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use anyhow::{Context, Result, bail};
use xmlcraft_syntax::{Severity, parse};
use xmlcraft_text::encoding::{decode, sniff};
use xmlcraft_validate::validate_against_schema;
use xmlcraft_xsd::dom::{self, Dom, El};
use xmlcraft_xsd::schema::Schema;
use xmlcraft_xsd::{LoadRequest, Loaded, SchemaLoader, XsdVersion, assemble, load_with};

use crate::conformance::{Tally, fetch_archive, read_baseline, suite_dir, write_baseline_of};
use crate::gates::root;

/// One release of the suite and how it is run.
struct Suite {
    /// The name of the command and of the baseline.
    name: &'static str,
    /// What the summary line calls it.
    title: &'static str,
    url: &'static str,
    sha256: &'static str,
    archive: &'static str,
    /// The folder the archive unpacks to.
    folder: &'static str,
    /// The version tokens the processor supports, for a suite whose tests carry them; `None` reads no `version` at all (the 2007
    /// release has none) and takes the first verdict of a test.
    tokens: Option<&'static [&'static str]>,
    /// The statuses of a test that is run.
    statuses: &'static [&'static str],
    /// The version of XML Schema the schemas are read by, whatever they ask for.
    version: XsdVersion,
}

/// The XML Schema Test Suite, release of 20 June 2007 (for XML Schema 1.0 second edition), as the W3C publishes it.
const XSDTESTS: Suite = Suite {
    name: "xsdtests",
    title: "XML Schema Test Suite 2007, XML Schema 1.0, accepted tests",
    url: "https://www.w3.org/XML/2004/xml-schema-test-suite/xmlschema2006-11-06/xsts-2007-06-20.tar.gz",
    sha256: "902176b25e4111cf96b08663107521a4992e8ea67aad6b815592a6a5b4b9ea06",
    archive: "xsts-2007-06-20.tar.gz",
    folder: "xmlschema2006-11-06",
    tokens: None,
    statuses: &["accepted"],
    version: XsdVersion::V1_0,
};

/// The version tokens of an XSD 1.1 processor (`common/xsts.xsd`): the version; full XPath 2.0 in conditional type assignment (the
/// assertions and alternatives are to be evaluated by the XPath engine of `xmlcraft-query`, not a subset); comments and processing
/// instructions left out of the tree an assertion sees (the default); the restriction of an `all` group checked when the schema is
/// built; XML 1.0 fifth edition names; Unicode 6.0.0 rather than 4.0.0 for the character classes (the tables of the regular
/// expressions are newer than either, and closer to 6).
const XSD11_TOKENS: &[&str] = &["1.1", "full-xpath-in-CTA", "comments-and-PIs-excluded", "CTR-all-compile", "XML-1.0", "XML-1.0-5e", "Unicode_6.0.0"];

/// The suite as the W3C keeps it on GitHub (`w3c/xsdtests`), with the XML Schema 1.1 tests, at the commit of 1 April 2026. Its
/// `00COPYRIGHT`: W3C Document Notice and License (copyright-documents-19990405); fetched into `conformance/`, never committed.
const XSDTESTS11: Suite = Suite {
    name: "xsdtests11",
    title: "XML Schema Test Suite (w3c/xsdtests 7bc3365), XML Schema 1.1, accepted and stable tests",
    url: "https://github.com/w3c/xsdtests/archive/7bc3365c652a322f3d762021b3879eb92dae7e30.tar.gz",
    sha256: "2aeff935632a3a13967fbe3d9a99a874de4bad7d9dde2987ac7adcc517b603ab",
    archive: "xsdtests-7bc3365c652a322f3d762021b3879eb92dae7e30.tar.gz",
    folder: "xsdtests-7bc3365c652a322f3d762021b3879eb92dae7e30",
    tokens: Some(XSD11_TOKENS),
    statuses: &["accepted", "stable"],
    version: XsdVersion::V1_1,
};

/// What a test is expected to give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    Valid,
    Invalid,
}

#[derive(Debug)]
struct SchemaTest {
    documents: Vec<String>,
    expected: Expected,
}

#[derive(Debug)]
struct InstanceTest {
    name: String,
    document: String,
    expected: Expected,
}

#[derive(Debug)]
struct Group {
    name: String,
    schema: Option<SchemaTest>,
    instances: Vec<InstanceTest>,
}

/// The attribute `local` of `el` (whatever its namespace: `xlink:href` is read as `href`).
fn attribute<'a>(el: &'a El, local: &str) -> Option<&'a str> {
    el.attrs.iter().find(|a| a.local == local).map(|a| a.value.as_str())
}

fn children<'a>(dom: &'a Dom, el: &'a El, local: &'a str) -> impl Iterator<Item = &'a El> + 'a {
    el.children.iter().filter_map(|&i| dom.elements.get(i)).filter(move |c| c.local == local)
}

/// Whether an element with a `version` attribute applies to a processor that supports `tokens` (joined by *or*: one supported token is
/// enough). Without the attribute, or in a suite whose `version`s are not read, it does.
fn applies(el: &El, tokens: Option<&[&str]>) -> bool {
    match (tokens, attribute(el, "version")) {
        (Some(supported), Some(version)) => version.split_ascii_whitespace().any(|t| supported.contains(&t)),
        _ => true,
    }
}

/// The expected validity, when the test is one that was accepted and says valid or invalid. In a suite with version tokens, the
/// verdict is that of an `expected` whose tokens the processor all supports (joined by *and*), before one without tokens.
fn expectation(dom: &Dom, test: &El, suite: &Suite) -> Option<Expected> {
    let accepted = children(dom, test, "current").any(|c| attribute(c, "status").is_some_and(|s| suite.statuses.contains(&s)));
    if !accepted {
        return None;
    }
    let validity = match suite.tokens {
        None => children(dom, test, "expected").find_map(|e| attribute(e, "validity")),
        Some(supported) => {
            let for_us = |e: &&El| attribute(e, "version").is_some_and(|v| v.split_ascii_whitespace().all(|t| supported.contains(&t)));
            children(dom, test, "expected")
                .find(for_us)
                .or_else(|| children(dom, test, "expected").find(|e| attribute(e, "version").is_none()))
                .and_then(|e| attribute(e, "validity"))
        }
    };
    match validity {
        Some("valid") => Some(Expected::Valid),
        Some("invalid") => Some(Expected::Invalid),
        _ => None,
    }
}

/// The test groups of a test set, and how many tests were left out (not accepted, not for this version, or neither valid nor
/// invalid).
fn groups_of(text: &str, suite: &Suite) -> (Vec<Group>, usize) {
    let parsed = parse(text);
    let dom = dom::build(&parsed.syntax());
    let mut skipped = 0usize;
    let mut groups = Vec::new();
    let Some(root) = dom.elements.first() else { return (groups, 0) };
    let set_applies = applies(root, suite.tokens);
    for group in children(&dom, root, "testGroup") {
        if !set_applies || !applies(group, suite.tokens) {
            skipped += children(&dom, group, "schemaTest").count() + children(&dom, group, "instanceTest").count();
            continue;
        }
        let name = attribute(group, "name").unwrap_or_default().to_owned();
        let mut schema = None;
        for test in children(&dom, group, "schemaTest") {
            match expectation(&dom, test, suite).filter(|_| applies(test, suite.tokens)) {
                Some(expected) if schema.is_none() => {
                    let documents = children(&dom, test, "schemaDocument").filter_map(|d| attribute(d, "href")).map(str::to_owned).collect();
                    schema = Some(SchemaTest { documents, expected });
                }
                Some(_) => {}
                None => skipped += 1,
            }
        }
        let mut instances = Vec::new();
        for test in children(&dom, group, "instanceTest") {
            let document = children(&dom, test, "instanceDocument").find_map(|d| attribute(d, "href"));
            match (expectation(&dom, test, suite).filter(|_| applies(test, suite.tokens)), document) {
                (Some(expected), Some(document)) => {
                    instances.push(InstanceTest {
                        name: attribute(test, "name").unwrap_or_default().to_owned(),
                        document: document.to_owned(),
                        expected,
                    });
                }
                _ => skipped += 1,
            }
        }
        groups.push(Group { name, schema, instances });
    }
    (groups, skipped)
}

/// Test groups whose verdict depends on whether the file system of the machine folds case, so that a ratchet that has to say the same on
/// a Mac, on Windows and on CI cannot count them. `schZ012_a` includes `schZ012_A.xsd`, which is the file itself on a Mac or on Windows and
/// no file on Linux (the suite tests that "file URLs are compared case-insensitively": that comparison is the file system's). Left out,
/// like the tests that are not accepted. (`_b` and `_c` ask for a file by another case than its own for an import, which is one file or none:
/// the loader knows a file by its real path, so they pass everywhere.)
const DEPEND_ON_THE_FILE_SYSTEM: &[&str] = &["msMeta/Schema_w3c.xml#schZ012_a"];

/// Whether the verdict on the group `id` (`set#name`) is not the same on every machine.
fn depends_on_the_file_system(id: &str) -> bool {
    DEPEND_ON_THE_FILE_SYSTEM.contains(&id)
}

/// The test sets the suite lists, as paths relative to the suite folder.
fn test_sets(suite_xml: &str) -> Vec<String> {
    let parsed = parse(suite_xml);
    let dom = dom::build(&parsed.syntax());
    let Some(root) = dom.elements.first() else { return Vec::new() };
    children(&dom, root, "testSetRef").filter_map(|r| attribute(r, "href")).map(str::to_owned).collect()
}

fn read_text(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    Some(decode(&bytes, &sniff(&bytes)).text)
}

/// Finds the schema documents a schema includes and imports: files next to the one that asks, and the W3C's `xml.xsd` and the like from
/// the schemas that ship with the app (the suite names them by a URL that is not fetched).
struct Files;

impl SchemaLoader for Files {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        let wanted = request.location.ok_or_else(|| "it names no location".to_owned())?;
        let joined = xmlcraft_resolve::join(request.base, wanted);
        if xmlcraft_resolve::scheme_of(&joined).is_some() {
            let file = joined.rsplit('/').next().unwrap_or(&joined);
            let path = xmlcraft_schemas::paths()
                .find(|p| p.ends_with(&format!("/{file}")))
                .ok_or_else(|| format!("{joined} is not among the schemas that ship"))?;
            return Ok(Loaded { text: xmlcraft_schemas::get_text(path).ok_or("no text")?, location: xmlcraft_schemas::uri_of(path) });
        }
        let text = read_text(Path::new(&joined)).ok_or_else(|| format!("{joined}: cannot be read"))?;
        Ok(Loaded { text, location: joined })
    }

    /// The real path of a file, so that one asked for under two names (`Types.xsd` and `types.xsd` on a file system that folds case) is one
    /// document, as in the app.
    fn identity(&self, location: &str) -> String {
        std::fs::canonicalize(location).map_or_else(|_| location.to_owned(), |real| real.to_string_lossy().into_owned())
    }
}

/// A schema built from the documents of a test, and its errors.
struct Built {
    schema: Schema,
    errors: Vec<String>,
}

/// The schema of a test is made from all the documents its `schemaDocument` elements list (xsts.xsd, `schemaTest`: "The schema for the
/// test is constructed from the set"). One is the root of the load; several are put together by a schema document made here, with no
/// target namespace, that includes each one without a target namespace and imports each one with one.
fn build(documents: &[String], set: &Path, version: XsdVersion) -> Option<Built> {
    let set_location = set.to_string_lossy();
    let (text, location) = match documents {
        [] => return None,
        [only] => {
            let location = xmlcraft_resolve::join(&set_location, only);
            (read_text(Path::new(&location))?, location)
        }
        many => (composed(many, &set_location, version), xmlcraft_resolve::join(&set_location, "(the schema of the test)")),
    };
    let loaded = load_with(&text, &location, &mut Files, Some(version));
    let assembly = assemble(&loaded);
    let errors = loaded
        .diagnostics
        .iter()
        .chain(&assembly.diagnostics)
        .filter(|d| d.diagnostic.severity() == Severity::Error)
        .map(|d| format!("{}: {}", d.diagnostic.code.key(), d.diagnostic.message()))
        .collect();
    Some(Built { schema: assembly.schema, errors })
}

/// A schema document that brings in each of `documents` (relative to `set`, the test set's location): included when it has no target
/// namespace (or cannot be read: the load then says what is wrong with it), imported with its namespace otherwise. A document without a
/// target namespace that another of them includes, redefines or (XSD 1.1) overrides is left to that one: it takes that document's namespace there (a
/// chameleon), and included here as well it would add its components a second time, in no namespace.
fn composed(documents: &[String], set: &str, version: XsdVersion) -> String {
    let escape = |v: &str| v.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
    let same = |location: &str| fs::canonicalize(location).map_or_else(|_| location.to_owned(), |p| p.to_string_lossy().into_owned());
    let read: Vec<(String, Option<xmlcraft_xsd::model::SchemaDocument>)> = documents
        .iter()
        .map(|document| {
            let location = xmlcraft_resolve::join(set, document);
            // Read as the load reads it: an include that 1.1 conditional inclusion takes out leaves nothing to include that document.
            let model = read_text(Path::new(&location)).and_then(|text| xmlcraft_xsd::read_with(&text, &location, Some(version)).document);
            (location, model)
        })
        .collect();
    let referenced: BTreeSet<String> = read
        .iter()
        .filter_map(|(location, model)| model.as_ref().map(|m| (location, m)))
        .flat_map(|(location, model)| {
            model.items.iter().filter_map(move |item| match item {
                xmlcraft_xsd::model::Item::Include(i) => Some(same(&xmlcraft_resolve::join(location, &i.schema_location))),
                xmlcraft_xsd::model::Item::Redefine(r) | xmlcraft_xsd::model::Item::Override(r) => {
                    Some(same(&xmlcraft_resolve::join(location, &r.schema_location)))
                }
                _ => None,
            })
        })
        .collect();
    let mut out = String::from("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">");
    for (location, model) in &read {
        match model.as_ref().and_then(|m| m.target_namespace.as_ref()) {
            Some(ns) => out.push_str(&format!("<xs:import namespace=\"{}\" schemaLocation=\"{}\"/>", escape(ns), escape(location))),
            None if model.is_some() && referenced.contains(&same(location)) => {}
            None => out.push_str(&format!("<xs:include schemaLocation=\"{}\"/>", escape(location))),
        }
    }
    out.push_str("</xs:schema>");
    out
}

/// The first problem of an instance against a schema, or none.
fn instance_problem(schema: &Schema, text: &str) -> Option<String> {
    let parsed = parse(text);
    if let Some(d) = parsed.diagnostics().iter().find(|d| d.severity() == Severity::Error) {
        return Some(format!("{}: {}", d.code.key(), d.message()));
    }
    validate_against_schema(&parsed.syntax(), schema)
        .iter()
        .find(|d| d.severity() == Severity::Error)
        .map(|d| format!("{}: {}", d.code.key(), d.message()))
}

fn passed(expected: Expected, problem: &Option<String>) -> bool {
    match expected {
        Expected::Valid => problem.is_none(),
        Expected::Invalid => problem.is_some(),
    }
}

/// `cargo xtask conformance xsdtests`: the 2007 release, as an XSD 1.0 processor.
pub fn run(fetch: bool, write: bool, verbose: bool) -> Result<()> {
    run_suite(&XSDTESTS, fetch, write, verbose)
}

/// `cargo xtask conformance xsdtests11`: the suite with the XSD 1.1 tests, as an XSD 1.1 processor.
pub fn run11(fetch: bool, write: bool, verbose: bool) -> Result<()> {
    run_suite(&XSDTESTS11, fetch, write, verbose)
}

fn run_suite(spec: &Suite, fetch: bool, write: bool, verbose: bool) -> Result<()> {
    // The XSD 1.1 assertions and type alternatives are evaluated by the engine's XPath engine.
    xmlcraft_engine::validation::install_schema_xpath();
    let name = spec.name;
    let dir = suite_dir();
    let suite = dir.join(spec.folder);
    if fetch && !suite.join("suite.xml").exists() {
        fetch_archive(&dir, spec.url, spec.sha256, spec.archive)?;
    }
    let suite_xml = suite.join("suite.xml");
    if !suite_xml.exists() {
        eprintln!("{name} is not fetched; run `cargo xtask conformance {name} --fetch` (skipping)");
        return Ok(());
    }
    let sets = test_sets(&read_text(&suite_xml).context("reading suite.xml")?);
    if sets.is_empty() {
        bail!("no test sets in {}", suite_xml.display());
    }

    // A panic is a failure like any other, listed in the baseline, not a reason to stop (and not noise).
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));

    let mut tallies: BTreeMap<(&'static str, String), Tally> = BTreeMap::new();
    let mut failed: BTreeSet<String> = BTreeSet::new();
    let mut details: BTreeMap<String, String> = BTreeMap::new();
    let mut skipped = 0usize;
    for set in &sets {
        let set_path = suite.join(set);
        let Some(text) = read_text(&set_path) else { bail!("the test set {set} cannot be read") };
        let contributor = set.split('/').next().unwrap_or_default().trim_end_matches("Meta").to_owned();
        let (groups, left_out) = groups_of(&text, spec);
        skipped += left_out;
        skipped +=
            groups.iter().filter(|g| !g.schema.as_ref().is_some_and(|s| s.expected == Expected::Valid)).map(|g| g.instances.len()).sum::<usize>();
        for group in groups {
            let id = format!("{set}#{}", group.name);
            if depends_on_the_file_system(&id) {
                skipped += usize::from(group.schema.is_some()) + group.instances.len();
                continue;
            }
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                let mut results: Vec<(&'static str, String, bool, String)> = Vec::new();
                let built = group.schema.as_ref().and_then(|s| build(&s.documents, &set_path, spec.version));
                if let (Some(test), Some(built)) = (&group.schema, &built) {
                    let problem = built.errors.first().cloned();
                    results.push(("schema", id.clone(), passed(test.expected, &problem), problem.unwrap_or_else(|| "no error".to_owned())));
                } else if group.schema.is_some() {
                    results.push(("schema", id.clone(), false, "the schema document cannot be read".to_owned()));
                }
                // The instances of a schema that is not in the suite as an accepted valid one have nothing to be valid against.
                let usable = group.schema.as_ref().is_some_and(|s| s.expected == Expected::Valid);
                for instance in group.instances.iter().filter(|_| usable) {
                    let test_id = format!("{id}/{}", instance.name);
                    let Some(built) = &built else {
                        results.push(("instance", test_id, false, "there is no schema to validate against".to_owned()));
                        continue;
                    };
                    let location = xmlcraft_resolve::join(&set_path.to_string_lossy(), &instance.document);
                    let Some(text) = read_text(Path::new(&location)) else {
                        results.push(("instance", test_id, false, "the instance cannot be read".to_owned()));
                        continue;
                    };
                    let problem = instance_problem(&built.schema, &text);
                    results.push(("instance", test_id, passed(instance.expected, &problem), problem.unwrap_or_else(|| "no error".to_owned())));
                }
                results
            }));
            match outcome {
                Ok(results) => {
                    for (kind, test_id, ok, detail) in results {
                        let tally = tallies.entry((kind, contributor.clone())).or_default();
                        tally.run += 1;
                        if ok {
                            tally.passed += 1;
                        } else {
                            failed.insert(test_id.clone());
                            details.insert(test_id, detail);
                        }
                    }
                }
                Err(_) => {
                    let tally = tallies.entry(("schema", contributor.clone())).or_default();
                    tally.run += 1;
                    failed.insert(id.clone());
                    details.insert(id, "PANIC".to_owned());
                }
            }
        }
    }
    std::panic::set_hook(previous_hook);

    println!("{name} ({}):", spec.title);
    for kind in ["schema", "instance"] {
        let (run, ok) = tallies.iter().filter(|((k, _), _)| *k == kind).fold((0, 0), |(r, p), (_, t)| (r + t.run, p + t.passed));
        let percent = if run == 0 { 100.0 } else { 100.0 * ok as f64 / run as f64 };
        println!("  {kind:<8} {ok:>6} / {run:<6} {percent:6.2}%");
        if verbose {
            for ((k, who), t) in &tallies {
                if *k == kind {
                    println!("    {who:<8} {:>6} / {}", t.passed, t.run);
                }
            }
        }
    }
    let (run, ok) = tallies.values().fold((0, 0), |(r, p), t| (r + t.run, p + t.passed));
    println!(
        "  all      {ok:>6} / {run:<6} {:6.2}%   ({skipped} tests left out: not accepted, {}or neither valid nor invalid)",
        100.0 * ok as f64 / run.max(1) as f64,
        if spec.tokens.is_some() { "not for this version, " } else { "" }
    );

    let baseline_path = root().join(format!("xtask/baselines/{name}.txt"));
    let baseline = read_baseline(&baseline_path)?;
    if write {
        write_baseline_of(&baseline_path, &failed, name, "test per line (the test set, the group, and the instance test)")?;
        println!("wrote {} ({} failing tests)", baseline_path.display(), failed.len());
        return Ok(());
    }
    let regressions: Vec<&String> = failed.difference(&baseline).collect();
    let fixed: Vec<&String> = baseline.difference(&failed).collect();
    for id in regressions.iter().take(200) {
        eprintln!("  NEW FAILURE {id}: {}", details.get(*id).map_or("", String::as_str));
    }
    for id in fixed.iter().take(200) {
        eprintln!("  now passes  {id}: remove it from xtask/baselines/{name}.txt (or run with --write)");
    }
    if verbose {
        for id in failed.intersection(&baseline) {
            println!("  known       {id}: {}", details.get(id).map_or("", String::as_str));
        }
    }
    if !regressions.is_empty() || !fixed.is_empty() {
        bail!("{} new failure(s), {} fixed test(s) not yet removed from the baseline", regressions.len(), fixed.len());
    }
    println!("  baseline holds: {} known failures", baseline.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use xmlcraft_xsd::model::QName;

    use super::*;

    const SET: &str = r#"<testSet xmlns="http://www.w3.org/XML/2004/xml-schema-test-suite/" xmlns:xlink="http://www.w3.org/1999/xlink" name="s">
      <testGroup name="g1">
        <schemaTest name="s1"><schemaDocument xlink:href="../d/a.xsd"/><schemaDocument xlink:href="../d/b.xsd"/><expected validity="valid"/><current status="accepted" date="2005-01-01"/></schemaTest>
        <instanceTest name="i1"><instanceDocument xlink:href="../d/a.xml"/><expected validity="valid"/><current status="accepted" date="2005-01-01"/></instanceTest>
        <instanceTest name="i2"><instanceDocument xlink:href="../d/b.xml"/><expected validity="invalid"/><current status="accepted" date="2005-01-01"/></instanceTest>
        <instanceTest name="queried"><instanceDocument xlink:href="../d/c.xml"/><expected validity="valid"/><current status="queried" date="2005-01-01"/></instanceTest>
        <instanceTest name="open"><instanceDocument xlink:href="../d/d.xml"/><expected validity="indeterminate"/><current status="accepted" date="2005-01-01"/></instanceTest>
      </testGroup>
      <testGroup name="g2">
        <schemaTest name="s2"><schemaDocument xlink:href="../d/x.xsd"/><expected validity="invalid"/><current status="accepted" date="2005-01-01"/></schemaTest>
      </testGroup>
      <testGroup name="g3">
        <schemaTest name="s3"><schemaDocument xlink:href="../d/y.xsd"/><expected validity="valid"/><current status="disputedTest" date="2005-01-01"/></schemaTest>
      </testGroup>
    </testSet>"#;

    #[test]
    fn the_schema_of_a_test_is_made_from_every_document_it_lists() {
        let dir = tempfile::tempdir().expect("dir");
        let set = dir.path().join("meta");
        std::fs::create_dir_all(&set).expect("meta");
        std::fs::create_dir_all(dir.path().join("d")).expect("d");
        let xs = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
        std::fs::write(dir.path().join("d/a.xsd"), format!("<xs:schema {xs} targetNamespace=\"urn:a\"><xs:element name=\"a\"/></xs:schema>"))
            .expect("a");
        // Each document declares an element of its own: the schema has both.
        std::fs::write(
            dir.path().join("d/b.xsd"),
            format!("<xs:schema {xs}><xs:element name=\"b\"><xs:complexType><xs:sequence><xs:any namespace=\"urn:a\"/></xs:sequence></xs:complexType></xs:element></xs:schema>"),
        )
        .expect("b");
        let set_file = set.join("s.testSet");
        let both = build(&["../d/a.xsd".to_owned(), "../d/b.xsd".to_owned()], &set_file, XsdVersion::V1_0).expect("built");
        assert!(both.errors.is_empty(), "{:?}", both.errors);
        let a = QName::new(Some("urn:a"), "a");
        let b = QName::new(None, "b");
        assert!(both.schema.element_by_name(&a).is_some() && both.schema.element_by_name(&b).is_some());
        let first = build(&["../d/a.xsd".to_owned()], &set_file, XsdVersion::V1_0).expect("built");
        assert!(first.schema.element_by_name(&b).is_none());
        // A document without a namespace that another listed one includes is that one's chameleon, and not also a schema in no
        // namespace.
        std::fs::write(dir.path().join("d/c.xsd"), format!("<xs:schema {xs}><xs:element name=\"c\"/></xs:schema>")).expect("c");
        std::fs::write(
            dir.path().join("d/n.xsd"),
            format!("<xs:schema {xs} targetNamespace=\"urn:n\"><xs:include schemaLocation=\"c.xsd\"/></xs:schema>"),
        )
        .expect("n");
        let chameleon = build(&["../d/n.xsd".to_owned(), "../d/c.xsd".to_owned()], &set_file, XsdVersion::V1_0).expect("built");
        assert!(chameleon.errors.is_empty(), "{:?}", chameleon.errors);
        assert!(chameleon.schema.element_by_name(&QName::new(Some("urn:n"), "c")).is_some());
        assert!(chameleon.schema.element_by_name(&QName::new(None, "c")).is_none());
        // An include that the version being tested leaves out (conditional inclusion) does not stand for the document it names.
        std::fs::write(
            dir.path().join("d/v.xsd"),
            format!(
                "<xs:schema {xs} xmlns:vc=\"http://www.w3.org/2007/XMLSchema-versioning\" targetNamespace=\"urn:v\">\
                 <xs:include schemaLocation=\"c.xsd\" vc:maxVersion=\"1.1\"/></xs:schema>"
            ),
        )
        .expect("v");
        let left_out = build(&["../d/v.xsd".to_owned(), "../d/c.xsd".to_owned()], &set_file, XsdVersion::V1_1).expect("built");
        assert!(left_out.errors.is_empty(), "{:?}", left_out.errors);
        assert!(left_out.schema.element_by_name(&QName::new(None, "c")).is_some());
        // A document that is missing is a mistake of the schema, not a schema of the others only.
        let missing = build(&["../d/a.xsd".to_owned(), "../d/none.xsd".to_owned()], &set_file, XsdVersion::V1_0).expect("built");
        assert!(!missing.errors.is_empty());
    }

    #[test]
    fn groups_that_depend_on_the_file_system_are_left_out_and_nothing_else() {
        assert!(depends_on_the_file_system("msMeta/Schema_w3c.xml#schZ012_a"));
        // The same name in another set, or a neighbour in the same one, is run.
        assert!(!depends_on_the_file_system("sunMeta/Schema_w3c.xml#schZ012_a"));
        assert!(!depends_on_the_file_system("msMeta/Schema_w3c.xml#schZ012_b"));
        assert!(!depends_on_the_file_system("msMeta/Schema_w3c.xml#schZ012_a/instance"));
        assert!(DEPEND_ON_THE_FILE_SYSTEM.iter().all(|id| id.split_once('#').is_some_and(|(set, group)| set.ends_with(".xml") && !group.is_empty())));
    }

    #[test]
    fn only_accepted_tests_that_say_valid_or_invalid_are_kept() {
        let (groups, skipped) = groups_of(SET, &XSDTESTS);
        assert_eq!(groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["g1", "g2", "g3"]);
        let g1 = &groups[0];
        let schema = g1.schema.as_ref().expect("a schema");
        assert_eq!((schema.documents.clone(), schema.expected), (vec!["../d/a.xsd".to_owned(), "../d/b.xsd".to_owned()], Expected::Valid));
        assert_eq!(
            g1.instances.iter().map(|i| (i.name.as_str(), i.expected)).collect::<Vec<_>>(),
            [("i1", Expected::Valid), ("i2", Expected::Invalid)]
        );
        assert_eq!(groups[1].schema.as_ref().map(|s| s.expected), Some(Expected::Invalid));
        assert!(groups[2].schema.is_none(), "a test that is not accepted is not run");
        assert_eq!(skipped, 3, "the queried instance, the indeterminate one and the disputed schema");
    }

    const VERSIONED: &str = r#"<testSet xmlns="http://www.w3.org/XML/2004/xml-schema-test-suite/" xmlns:xlink="http://www.w3.org/1999/xlink" name="v" version="1.0 1.1">
      <testGroup name="both">
        <schemaTest name="s"><schemaDocument xlink:href="a.xsd"/><expected validity="valid"/><current status="accepted" date="2008-01-01"/></schemaTest>
        <instanceTest name="per-version"><instanceDocument xlink:href="a.xml"/><expected validity="valid" version="1.0"/><expected validity="invalid" version="1.1"/><current status="accepted" date="2008-01-01"/></instanceTest>
        <instanceTest name="per-version-reversed"><instanceDocument xlink:href="a.xml"/><expected validity="invalid" version="1.1"/><expected validity="valid" version="1.0"/><current status="stable" date="2008-01-01"/></instanceTest>
        <instanceTest name="general-and-specific"><instanceDocument xlink:href="a.xml"/><expected validity="valid"/><expected validity="invalid" version="1.1"/><current status="accepted" date="2008-01-01"/></instanceTest>
        <instanceTest name="only-1.0" version="1.0"><instanceDocument xlink:href="a.xml"/><expected validity="valid"/><current status="accepted" date="2008-01-01"/></instanceTest>
        <instanceTest name="needs-all" ><instanceDocument xlink:href="a.xml"/><expected validity="valid" version="1.1 Unicode_4.0.0"/><current status="accepted" date="2008-01-01"/></instanceTest>
        <instanceTest name="any-of" version="1.0 full-xpath-in-CTA"><instanceDocument xlink:href="a.xml"/><expected validity="valid"/><current status="accepted" date="2008-01-01"/></instanceTest>
      </testGroup>
      <testGroup name="old" version="1.0">
        <schemaTest name="s"><schemaDocument xlink:href="b.xsd"/><expected validity="valid"/><current status="accepted" date="2008-01-01"/></schemaTest>
        <instanceTest name="i"><instanceDocument xlink:href="b.xml"/><expected validity="valid"/><current status="accepted" date="2008-01-01"/></instanceTest>
      </testGroup>
    </testSet>"#;

    fn verdicts(groups: &[Group]) -> Vec<(&str, &str, Expected)> {
        groups.iter().flat_map(|g| g.instances.iter().map(move |i| (g.name.as_str(), i.name.as_str(), i.expected))).collect()
    }

    #[test]
    fn version_tokens_select_the_tests_and_the_verdict_of_an_xsd_1_1_processor() {
        let (groups, skipped) = groups_of(VERSIONED, &XSDTESTS11);
        assert_eq!(
            verdicts(&groups),
            [
                ("both", "per-version", Expected::Invalid),
                ("both", "per-version-reversed", Expected::Invalid),
                ("both", "general-and-specific", Expected::Invalid),
                ("both", "any-of", Expected::Valid),
            ]
        );
        // `only-1.0` is not for 1.1, `needs-all` asks for a Unicode version the processor does not take, and the group `old` (a schema
        // and an instance) is for 1.0 only.
        assert_eq!(skipped, 4);
    }

    #[test]
    fn a_test_set_for_another_version_is_left_out_whole() {
        let only_10 = VERSIONED.replacen("version=\"1.0 1.1\"", "version=\"1.0\"", 1);
        let (groups, skipped) = groups_of(&only_10, &XSDTESTS11);
        assert!(groups.is_empty());
        assert_eq!(skipped, 9, "the two schemas and seven instances");
    }

    #[test]
    fn the_1_0_suite_reads_no_version_and_takes_the_first_verdict() {
        let (groups, skipped) = groups_of(VERSIONED, &XSDTESTS);
        assert_eq!(
            verdicts(&groups),
            [
                ("both", "per-version", Expected::Valid),
                ("both", "general-and-specific", Expected::Valid),
                ("both", "only-1.0", Expected::Valid),
                ("both", "needs-all", Expected::Valid),
                ("both", "any-of", Expected::Valid),
                ("old", "i", Expected::Valid),
            ]
        );
        assert_eq!(skipped, 1, "the stable test: only accepted ones are run in the 2007 release");
    }

    #[test]
    fn the_two_suites_are_pinned_apart() {
        for suite in [&XSDTESTS, &XSDTESTS11] {
            assert!(suite.url.starts_with("https://") && suite.url.ends_with(suite.archive.trim_start_matches("xsdtests-")));
            assert!(suite.sha256.len() == 64 && suite.sha256.chars().all(|c| c.is_ascii_hexdigit()));
        }
        assert_ne!(XSDTESTS.folder, XSDTESTS11.folder);
        assert_ne!(XSDTESTS.name, XSDTESTS11.name);
    }

    #[test]
    fn the_test_sets_are_those_the_suite_lists() {
        let suite = r#"<ts:testSuite xmlns:ts="http://www.w3.org/XML/2004/xml-schema-test-suite/" xmlns:xlink="http://www.w3.org/1999/xlink">
          <ts:testSetRef xlink:href="sunMeta/A.testSet"/><ts:testSetRef xlink:href="msMeta/B.xml"/></ts:testSuite>"#;
        assert_eq!(test_sets(suite), ["sunMeta/A.testSet", "msMeta/B.xml"]);
        assert!(test_sets("not xml at all").is_empty());
    }

    #[test]
    fn a_verdict_agrees_with_the_expectation_exactly() {
        assert!(passed(Expected::Valid, &None) && !passed(Expected::Valid, &Some("e".to_owned())));
        assert!(passed(Expected::Invalid, &Some("e".to_owned())) && !passed(Expected::Invalid, &None));
    }

    #[test]
    fn an_instance_with_a_problem_says_which() {
        let schema = {
            let text = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"a\" type=\"xs:int\"/></xs:schema>";
            let loaded = xmlcraft_xsd::load(text, "mem:a.xsd", &mut xmlcraft_xsd::NoLoader);
            assemble(&loaded).schema
        };
        assert_eq!(instance_problem(&schema, "<a>1</a>"), None);
        assert!(instance_problem(&schema, "<a>x</a>").is_some_and(|p| p.starts_with("cvc.")), "a validity problem");
        assert!(instance_problem(&schema, "<a>").is_some(), "a document that is not well-formed is a problem too");
    }
}
