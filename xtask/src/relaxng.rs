//! `cargo xtask conformance relaxng`: James Clark's RELAX NG test suites (`spectest.xml` and `compacttest.xml`, from the Jing and
//! Trang repository, BSD 3-Clause, Thai Open Source Software Center Ltd) against `xmlcraft-relaxng`, with the ratchet of
//! `xtask/baselines/relaxng.txt`.
//!
//! A test case of `spectest.xml` is a schema that must be refused (`incorrect`), or one that must be accepted (`correct`) with documents that are valid
//! and invalid for it. The documents that a schema includes are the case's `resource`s and `dir`s. Four things are counted: schemas
//! accepted, schemas refused, valid documents accepted and invalid documents refused. A panic is that case's failure.
//!
//! A case of `compacttest.xml` is a schema in the compact syntax that is refused, or one that is read, mostly with the same schema
//! in the XML syntax: the two must then be judged alike (many are no correct schema, a lone `text` say) and, when accepted, have the
//! same simple form.
//!
//! The known failures: schemas that the suite expects to be refused for names that start with a combining mark, which XML 1.0 has
//! allowed since its fifth edition (the suite dates from the second), and one compact case whose XML form includes a file that the
//! suite leaves out, so there is nothing to judge it by.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};

use anyhow::{Context, Result, bail};
use xmlcraft_relaxng::{Loaded, Loader, Schema, Syntax};
use xmlcraft_syntax::{SyntaxKind, SyntaxNode};

use crate::conformance::{Tally, download_checked, read_baseline, suite_dir, write_baseline_of};
use crate::gates::root;
use crate::jsonschema::QuietPanics;

const COMMIT: &str = "263a35a5e3ebbfccf8eb9752077e59cde9acc9a1";
const FOLDER: &str = "relaxng";
/// A file of the repository: its path, its SHA-256 and the name it is kept under.
type Source = (&'static str, &'static str, &'static str);
const SPEC: Source = ("mod/rng-validate/test/spectest.xml", "3812289f941d4a1aa8ad0ab0f5e16f85f59d912eec710feb86b6b14a6e942a96", "spectest.xml");
const COMPACT: Source =
    ("mod/rng-schema/test/compacttest.xml", "3d541771f488d6a4efe0c788df98e16f152550d7b06ba081097a5d123d7fbe52", "compacttest.xml");

/// A schema and what it is tested with, each as a document of its own.
#[derive(Default)]
struct Case {
    section: String,
    /// The files of the case, by their paths under `t/`.
    files: HashMap<String, String>,
    correct: Option<String>,
    incorrect: Option<String>,
    valid: Vec<String>,
    invalid: Vec<String>,
}

struct Files<'a>(&'a HashMap<String, String>);

impl Loader for Files<'_> {
    fn load(&mut self, href: &str, base: &str) -> Result<Loaded, String> {
        let location = xmlcraft_resolve::join(base, href);
        self.0.get(&location).map(|text| Loaded { text: text.clone(), location }).ok_or_else(|| "no such file in the test case".to_owned())
    }
}

fn name_of(node: &SyntaxNode) -> Option<String> {
    let start = node.children().find(|c| c.kind() == SyntaxKind::StartTag)?;
    let name = start.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
    Some(name.text().to_owned())
}

fn elements(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> {
    node.children().filter(|c| c.kind() == SyntaxKind::Element)
}

fn attributes(node: &SyntaxNode) -> Vec<(String, String)> {
    let Some(start) = node.children().find(|c| c.kind() == SyntaxKind::StartTag) else { return Vec::new() };
    start
        .children()
        .filter(|c| c.kind() == SyntaxKind::Attribute)
        .filter_map(|a| {
            let name = a.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
            let value = a.children().find(|c| c.kind() == SyntaxKind::AttrValue)?.text().to_string();
            Some((name.text().to_owned(), value.get(1..value.len().saturating_sub(1)).unwrap_or_default().to_owned()))
        })
        .collect()
}

fn text_of(node: &SyntaxNode) -> String {
    node.children_with_tokens().filter_map(|c| c.into_token()).filter(|t| t.kind() == SyntaxKind::Text).map(|t| t.text().to_owned()).collect()
}

/// The element `node` of the suite as a document: its text, with the namespace declarations of the elements around it and the
/// entities of the suite's DOCTYPE written out.
fn document(node: &SyntaxNode, entities: &[(String, String)]) -> Result<String> {
    let mut text = node.text().to_string();
    let own: Vec<String> = attributes(node).into_iter().map(|(n, _)| n).collect();
    let mut inherited: Vec<(String, String)> = Vec::new();
    for ancestor in node.ancestors().skip(1).filter(|a| a.kind() == SyntaxKind::Element) {
        for (name, value) in attributes(&ancestor) {
            if (name == "xmlns" || name.starts_with("xmlns:")) && !own.contains(&name) && !inherited.iter().any(|(n, _)| *n == name) {
                inherited.push((name, value));
            }
        }
    }
    if !inherited.is_empty() {
        let name = name_of(node).context("an element without a name")?;
        let at = 1 + name.len();
        let declarations: String = inherited.iter().map(|(n, v)| format!(" {n}=\"{v}\"")).collect();
        text.insert_str(at, &declarations);
    }
    for (name, value) in entities {
        text = text.replace(&format!("&{name};"), value);
    }
    Ok(text)
}

/// The files of a `resource` or `dir`, under `prefix`.
fn files(node: &SyntaxNode, prefix: &str, entities: &[(String, String)], out: &mut HashMap<String, String>, depth: usize) -> Result<()> {
    if depth > 16 {
        bail!("directories nested too deeply");
    }
    let name = attributes(node).into_iter().find(|(n, _)| n == "name").map(|(_, v)| v).context("a resource or dir without a name")?;
    match name_of(node).as_deref() {
        Some("resource") => {
            let inner = elements(node).next().context("an empty resource")?;
            out.insert(format!("{prefix}{name}"), document(&inner, entities)?);
        }
        _ => {
            for child in elements(node) {
                files(&child, &format!("{prefix}{name}/"), entities, out, depth + 1)?;
            }
        }
    }
    Ok(())
}

/// The test cases of the suite, in the order of the file.
fn cases(text: &str) -> Result<Vec<Case>> {
    let parsed = xmlcraft_syntax::parse(text);
    if parsed.diagnostics().iter().any(|d| d.severity() == xmlcraft_syntax::Severity::Error) {
        bail!("the suite is not well-formed: {}", parsed.diagnostics().first().map(|d| d.message()).unwrap_or_default());
    }
    let root = parsed.syntax();
    let entities: Vec<(String, String)> = xmlcraft_dtd::doctype_parts(&root)
        .and_then(|parts| parts.subset)
        .and_then(|range| text.get(range.clone()).map(|s| xmlcraft_dtd::parse_internal_subset(s, range.start)))
        .map(|read| {
            read.dtd
                .general_entities
                .into_iter()
                .filter_map(|e| match e.value {
                    xmlcraft_dtd::EntityValue::Internal(value) => Some((e.name, value)),
                    xmlcraft_dtd::EntityValue::External(_) => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for node in root.descendants().filter(|n| n.kind() == SyntaxKind::Element && name_of(n).as_deref() == Some("testCase")) {
        let mut case = Case::default();
        for child in elements(&node) {
            let inner = || elements(&child).next().map(|e| document(&e, &entities)).transpose();
            match name_of(&child).as_deref() {
                Some("section") => case.section = text_of(&child).trim().to_owned(),
                Some("resource" | "dir") => files(&child, "t/", &entities, &mut case.files, 0)?,
                Some("correct") => case.correct = inner()?,
                Some("incorrect") => case.incorrect = inner()?,
                Some("valid") => case.valid.extend(inner()?),
                Some("invalid") => case.invalid.extend(inner()?),
                _ => {}
            }
        }
        if case.section.is_empty() {
            case.section = node
                .ancestors()
                .skip(1)
                .flat_map(|a| elements(&a).find(|c| name_of(c).as_deref() == Some("section")))
                .map(|s| text_of(&s).trim().to_owned())
                .next()
                .unwrap_or_default();
        }
        if case.correct.is_none() && case.incorrect.is_none() {
            bail!("test case {} has no schema", out.len() + 1);
        }
        out.push(case);
    }
    Ok(out)
}

/// The character that a predefined entity or character reference stands for.
fn referred(reference: &str) -> Result<char> {
    let name = reference.strip_prefix('&').and_then(|r| r.strip_suffix(';')).unwrap_or(reference);
    let found = match name {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => match name.strip_prefix('#') {
            Some(number) => match number.strip_prefix('x') {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => number.parse().ok(),
            }
            .and_then(char::from_u32),
            None => None,
        },
    };
    found.with_context(|| format!("the reference {reference}"))
}

/// The text of an element of the compact suite: character data, CDATA sections and the predefined references.
fn content_of(node: &SyntaxNode) -> Result<String> {
    let mut out = String::new();
    for child in node.children_with_tokens() {
        if let Some(t) = child.as_token() {
            match t.kind() {
                SyntaxKind::Text => out.push_str(t.text()),
                SyntaxKind::EntityRef | SyntaxKind::CharRef => out.push(referred(t.text())?),
                _ => {}
            }
        } else if let Some(n) = child.as_node().filter(|n| n.kind() == SyntaxKind::CData) {
            let text = n.text().to_string();
            out.push_str(text.strip_prefix("<![CDATA[").and_then(|t| t.strip_suffix("]]>")).context("a CDATA section")?);
        }
    }
    Ok(out.replace("\r\n", "\n"))
}

/// A case of the compact suite: the schema in the compact syntax and, mostly, the same in the XML syntax.
#[derive(Default)]
struct CompactCase {
    compact_files: HashMap<String, String>,
    xml_files: HashMap<String, String>,
    correct: Option<String>,
    incorrect: Option<String>,
    xml: Option<String>,
}

fn compact_cases(text: &str) -> Result<Vec<CompactCase>> {
    let parsed = xmlcraft_syntax::parse(text);
    if parsed.diagnostics().iter().any(|d| d.severity() == xmlcraft_syntax::Severity::Error) {
        bail!("the suite is not well-formed: {}", parsed.diagnostics().first().map(|d| d.message()).unwrap_or_default());
    }
    let mut out = Vec::new();
    for node in parsed.syntax().descendants().filter(|n| n.kind() == SyntaxKind::Element && name_of(n).as_deref() == Some("testCase")) {
        let mut case = CompactCase::default();
        for syntax in elements(&node) {
            let compact = name_of(&syntax).as_deref() == Some("compact");
            for child in elements(&syntax) {
                match (compact, name_of(&child).as_deref()) {
                    (true, Some("correct")) => case.correct = Some(content_of(&child)?),
                    (true, Some("incorrect")) => case.incorrect = Some(content_of(&child)?),
                    (true, Some("resource")) => {
                        let name = attributes(&child).into_iter().find(|(n, _)| n == "name").context("a resource without a name")?.1;
                        case.compact_files.insert(format!("t/{name}"), content_of(&child)?);
                    }
                    (false, Some("correct")) => case.xml = elements(&child).next().map(|e| document(&e, &[])).transpose()?,
                    (false, Some("resource" | "dir")) => files(&child, "t/", &[], &mut case.xml_files, 0)?,
                    _ => {}
                }
            }
        }
        if case.correct.is_none() && case.incorrect.is_none() {
            bail!("compact test case {} has no schema", out.len() + 1);
        }
        out.push(case);
    }
    Ok(out)
}

fn compile(schema: &str, files: &HashMap<String, String>, syntax: Syntax) -> (Option<Schema>, String) {
    let out = xmlcraft_relaxng::compile(schema, "t/schema", syntax, &mut Files(files));
    let why = out.errors.first().map(|e| e.message.clone()).unwrap_or_default();
    (out.schema, why)
}

/// Whether `instance` is well-formed, and what validating it says (the first problem).
fn validate(schema: &Schema, instance: &str) -> Result<Option<String>, String> {
    let parsed = xmlcraft_syntax::parse(instance);
    if let Some(d) = parsed.diagnostics().iter().find(|d| d.severity() == xmlcraft_syntax::Severity::Error) {
        return Err(format!("not well-formed: {}", d.message()));
    }
    Ok(schema.validate(&parsed.syntax()).into_iter().next().map(|p| p.message))
}

#[derive(Default)]
struct Outcome {
    tallies: BTreeMap<&'static str, Tally>,
    failed: BTreeSet<String>,
    details: BTreeMap<String, String>,
}

impl Outcome {
    fn check(&mut self, check: &'static str, id: &str, result: Result<(), String>) {
        let tally = self.tallies.entry(check).or_default();
        tally.run += 1;
        match result {
            Ok(()) => tally.passed += 1,
            Err(detail) => {
                self.failed.insert(id.to_owned());
                self.details.insert(id.to_owned(), detail);
            }
        }
    }
}

/// The result of `f`, a panic as an error.
fn guarded<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("PANIC".to_owned()))
}

fn run_case(outcome: &mut Outcome, id: &str, case: &Case) {
    if let Some(schema) = &case.incorrect {
        let result = guarded(|| match compile(schema, &case.files, Syntax::Xml) {
            (None, _) => Ok(()),
            (Some(_), _) => Err("accepted a schema that is not correct".to_owned()),
        });
        outcome.check("refuse", &format!("{id} | refuse"), result);
    }
    let Some(schema) = &case.correct else { return };
    let compiled = guarded(|| match compile(schema, &case.files, Syntax::Xml) {
        (Some(s), _) => Ok(s),
        (None, why) => Err(format!("refused a correct schema: {why}")),
    });
    outcome.check("accept", &format!("{id} | accept"), compiled.as_ref().map(|_| ()).map_err(Clone::clone));
    let instances = [("valid", &case.valid), ("invalid", &case.invalid)];
    for (check, list) in instances {
        for (i, instance) in list.iter().enumerate() {
            let result = match &compiled {
                Ok(schema) => guarded(|| match (check, validate(schema, instance)?) {
                    ("valid", None) | ("invalid", Some(_)) => Ok(()),
                    ("valid", Some(why)) => Err(format!("refused a valid document: {why}")),
                    _ => Err("accepted a document that is not valid".to_owned()),
                }),
                Err(why) => Err(why.clone()),
            };
            outcome.check(check, &format!("{id} | {check} {}", i + 1), result);
        }
    }
}

fn run_compact_case(outcome: &mut Outcome, id: &str, case: &CompactCase) {
    if let Some(schema) = &case.incorrect {
        let result = guarded(|| match compile(schema, &case.compact_files, Syntax::Compact) {
            (None, _) => Ok(()),
            (Some(_), _) => Err("accepted a schema that is not correct".to_owned()),
        });
        outcome.check("refuse", &format!("{id} | refuse"), result);
    }
    let Some(schema) = &case.correct else { return };
    // Many of the suite's schemas are correct as text but not as schemas (one that is only a value, say): the XML form tells.
    let reference = case.xml.as_ref().and_then(|xml| guarded(|| Ok(compile(xml, &case.xml_files, Syntax::Xml))).ok());
    let found = guarded(|| Ok(compile(schema, &case.compact_files, Syntax::Compact)));
    let verdict = match (&found, &reference) {
        (Err(panic), _) => Err(panic.clone()),
        (Ok((Some(_), _)), None | Some((Some(_), _))) => Ok(()),
        (Ok((Some(_), _)), Some((None, why))) => Err(format!("accepted a schema whose XML form is refused: {why}")),
        (Ok((None, why)), Some((None, expected))) if why == expected => Ok(()),
        (Ok((None, why)), Some((None, expected))) => Err(format!("refused for another reason than the XML form: {why} (not: {expected})")),
        (Ok((None, why)), _) => Err(format!("refused a correct schema: {why}")),
    };
    outcome.check("verdict", &format!("{id} | verdict"), verdict);
    if let (Ok((Some(found), _)), Some((Some(expected), _))) = (&found, &reference) {
        let result = guarded(|| {
            let (found, expected) = (found.simple_form(), expected.simple_form());
            if found == expected { Ok(()) } else { Err(format!("means something else:\n    {found}\n  not\n    {expected}")) }
        });
        outcome.check("same", &format!("{id} | same"), result);
    }
}

const CHECKS: &[(&str, &str)] = &[
    ("accept", "correct schemas accepted"),
    ("refuse", "incorrect schemas refused"),
    ("valid", "valid documents accepted"),
    ("invalid", "invalid documents refused"),
    ("verdict", "correct compact schemas judged as their XML form is"),
    ("same", "compact schemas meaning what their XML form means"),
];

/// The suite of `source`, fetched first when asked; nothing when it is not there.
fn suite(source: Source, fetch: bool) -> Result<Option<String>> {
    let dir = suite_dir().join(FOLDER);
    let (path, sha256, file) = source;
    let suite = dir.join(file);
    if fetch && !suite.exists() {
        let url = format!("https://raw.githubusercontent.com/relaxng/jing-trang/{COMMIT}/{path}");
        download_checked(&dir, &url, sha256, file)?;
    }
    if !suite.exists() {
        return Ok(None);
    }
    fs::read_to_string(&suite).with_context(|| format!("reading {}", suite.display())).map(Some)
}

/// The schemas of the two suites, if fetched, as seeds for `cargo xtask fuzz --as relaxng`: in the order of the files, so that a
/// seed number means the same schema on every run.
pub(crate) fn fuzz_seeds() -> Vec<(String, Vec<u8>)> {
    let ordered = |files: HashMap<String, String>| files.into_iter().collect::<BTreeMap<_, _>>().into_values();
    let mut schemas = Vec::new();
    if let Ok(Some(text)) = suite(SPEC, false) {
        for (i, case) in cases(&text).unwrap_or_default().into_iter().enumerate() {
            let all = case.correct.into_iter().chain(case.incorrect).chain(ordered(case.files));
            schemas.extend(all.map(|schema| (format!("spectest-{i}.rng"), schema.into_bytes())));
        }
    }
    if let Ok(Some(text)) = suite(COMPACT, false) {
        for (i, case) in compact_cases(&text).unwrap_or_default().into_iter().enumerate() {
            let all = case.correct.into_iter().chain(case.incorrect).chain(ordered(case.compact_files));
            schemas.extend(all.map(|schema| (format!("compacttest-{i}.rnc"), schema.into_bytes())));
        }
    }
    schemas.retain(|(_, bytes)| bytes.len() <= 8 * 1024);
    schemas
}

/// Print the pass rates of one suite and add its failures to `all`.
fn report(title: &str, outcome: Outcome, all: &mut Outcome) {
    println!("{title}");
    for (check, what) in CHECKS {
        if let Some(t) = outcome.tallies.get(check) {
            println!("  {check:<7} {:>4} / {:<4} {:6.2}%  {what}", t.passed, t.run, 100.0 * t.passed as f64 / t.run.max(1) as f64);
        }
    }
    let (run, ok) = outcome.tallies.values().fold((0, 0), |(r, p), t| (r + t.run, p + t.passed));
    println!("  all     {ok:>4} / {run:<4} {:6.2}%", 100.0 * ok as f64 / run.max(1) as f64);
    all.failed.extend(outcome.failed);
    all.details.extend(outcome.details);
}

pub fn run(fetch: bool, write: bool, verbose: bool) -> Result<()> {
    let (Some(spec), Some(compact)) = (suite(SPEC, fetch)?, suite(COMPACT, fetch)?) else {
        eprintln!("relaxng is not fetched; run `cargo xtask conformance relaxng --fetch` (skipping)");
        return Ok(());
    };
    let (spec, compact) = (cases(&spec)?, compact_cases(&compact)?);
    if spec.is_empty() || compact.is_empty() {
        bail!("a RELAX NG suite has no test cases");
    }

    let _quiet = QuietPanics::new();
    let mut all = Outcome::default();
    let mut outcome = Outcome::default();
    for (n, case) in spec.iter().enumerate() {
        run_case(&mut outcome, &format!("spec {} (section {})", n + 1, case.section), case);
    }
    report(&format!("relaxng (James Clark's test suite, spectest.xml, {} cases):", spec.len()), outcome, &mut all);
    let mut outcome = Outcome::default();
    for (n, case) in compact.iter().enumerate() {
        run_compact_case(&mut outcome, &format!("compact {}", n + 1), case);
    }
    report(&format!("relaxng compact syntax (compacttest.xml, {} cases):", compact.len()), outcome, &mut all);

    let baseline_path = root().join("xtask/baselines/relaxng.txt");
    let baseline = read_baseline(&baseline_path)?;
    if write {
        write_baseline_of(&baseline_path, &all.failed, "relaxng", "check per line (the test case, its section and the check)")?;
        println!("wrote {} ({} failing checks)", baseline_path.display(), all.failed.len());
        return Ok(());
    }
    let regressions: Vec<&String> = all.failed.difference(&baseline).collect();
    let fixed: Vec<&String> = baseline.difference(&all.failed).collect();
    for id in regressions.iter().take(200) {
        eprintln!("  NEW FAILURE {id}: {}", all.details.get(*id).map_or("", String::as_str));
    }
    for id in fixed.iter().take(200) {
        eprintln!("  now passes  {id}: remove it from xtask/baselines/relaxng.txt (or run with --write)");
    }
    if verbose {
        for id in all.failed.intersection(&baseline) {
            println!("  known       {id}: {}", all.details.get(id).map_or("", String::as_str));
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

    const SUITE: &str = r#"<!DOCTYPE testSuite [<!ENTITY e "<b/>">]>
<testSuite><testSuite><section>9</section>
<testCase><resource name="x"><element name="b" xmlns="http://relaxng.org/ns/structure/1.0"><empty/></element></resource>
<dir name="d"><resource name="y"><empty/></resource></dir>
<correct><element name="a" xmlns="http://relaxng.org/ns/structure/1.0"><externalRef href="x"/></element></correct>
<valid><a>&e;</a></valid><invalid><a/></invalid></testCase>
<testCase><incorrect><nothing/></incorrect></testCase>
</testSuite></testSuite>"#;

    #[test]
    fn cases_are_read_with_their_files_and_entities_and_run() {
        let cases = cases(SUITE).unwrap();
        assert_eq!(cases.len(), 2);
        let first = &cases[0];
        assert_eq!((first.section.as_str(), first.files.len()), ("9", 2));
        assert!(first.files.contains_key("t/x") && first.files.contains_key("t/d/y"));
        assert_eq!(first.valid, ["<a><b/></a>"]);
        let mut outcome = Outcome::default();
        for case in &cases {
            run_case(&mut outcome, "c", case);
        }
        assert!(outcome.failed.is_empty(), "{:?}", outcome.details);
        assert_eq!(outcome.tallies.values().map(|t| t.run).sum::<usize>(), 4);
    }

    const COMPACT_SUITE: &str = r#"<testSuite>
<testCase><compact><resource name="x.rnc">element b { empty }</resource><correct><![CDATA[element a { external "x.rnc" }]]></correct></compact>
<xml><resource name="x.rng"><element name="b" xmlns="http://relaxng.org/ns/structure/1.0"><empty/></element></resource>
<correct><element name="a" xmlns="http://relaxng.org/ns/structure/1.0"><externalRef href="x.rng"/></element></correct></xml></testCase>
<testCase><compact><incorrect>element a &#x7b; &lt; }</incorrect></compact></testCase>
<testCase><compact><correct>text</correct></compact><xml><correct><text xmlns="http://relaxng.org/ns/structure/1.0"/></correct></xml></testCase>
</testSuite>"#;

    #[test]
    fn compact_cases_are_read_and_compared_with_the_xml_form() {
        let cases = compact_cases(COMPACT_SUITE).unwrap();
        assert_eq!(cases.len(), 3);
        assert_eq!(cases[1].incorrect.as_deref(), Some("element a { < }"));
        let mut outcome = Outcome::default();
        for case in &cases {
            run_compact_case(&mut outcome, "c", case);
        }
        assert!(outcome.failed.is_empty(), "{:?}", outcome.details);
        assert_eq!(outcome.tallies.get("same").map(|t| t.passed), Some(1));
        // A schema that means something else is a failure.
        let mut other = compact_cases(COMPACT_SUITE).unwrap().remove(0);
        other.correct = Some("element a { empty }".to_owned());
        let mut outcome = Outcome::default();
        run_compact_case(&mut outcome, "c", &other);
        assert_eq!(outcome.failed.iter().collect::<Vec<_>>(), ["c | same"]);
    }
}
