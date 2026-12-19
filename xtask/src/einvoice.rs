//! `cargo xtask conformance einvoice`: KoSIT's published XRechnung tests against `xmlcraft_einvoice::validate` (the bundled schemas
//! and rules, nothing downloaded), with the ratchet of `xtask/baselines/einvoice.txt`.
//!
//! Two sets of KoSIT's (Koordinierungsstelle für IT-Standards), both Apache-2.0, both fetched and nothing of them committed or
//! redistributed:
//!
//! - **the XRechnung testsuite**, release `v2026-08-31` (`xrechnung-3.0.2-testsuite-2026-08-31.zip`, published with the XRechnung
//!   Schematron 2.6.0 that XmlCraft bundles): the business cases (`instances/standard`, `instances/extension`) and the technical cases
//!   (`instances/technical-cases`), UBL and CII. Every one of them is a *valid* XRechnung 3.0 invoice (the suite has no invalid
//!   instances and names no rules), so it measures one thing, the verdict:
//!   - **valid**: the instance is recognised, the XML Schema, EN 16931 and XRechnung stages all run and pass (no finding of severity
//!     fatal), and every check of the rules was evaluated;
//! - **the unit tests of the XRechnung Schematron**, tag `v2.6.0` of `itplr-kosit/xrechnung-schematron` (`test/instances/{cii,ubl-inv,
//!   ubl-cn}`): instances annotated with XML-MutaTe instructions (`<?xmute mutator="…" schematron-invalid="xrubl:BR-DE-18" …?>`). Each
//!   instruction makes one or more variants of its document by changing the element that follows it (as XML-MutaTe's public
//!   documentation describes the mutators: `identity` keeps the document, `remove` drops the element or the named `attribute`, `empty`
//!   drops its content or empties the named `attribute`, `code` sets its text or the named `attribute` to each of the `values` in
//!   turn, `whitespace` puts whitespace before, after and instead of its text) and says which rules each variant breaks and which it
//!   keeps. Two measures, by rule:
//!   - **fires**: a rule named in `schematron-invalid` is reported for the variant;
//!   - **quiet**: a rule named in `schematron-valid` is not reported for it.
//!
//!   Other rules a variant breaks are not looked at (these unit-test instances need not be valid invoices otherwise). A variant
//!   runs the rule stages its instruction names (the XRechnung rules; the EN 16931 ones for a `cenubl:`/`cencii:` rule): only named
//!   rules are judged, and the full pipeline is measured on the testsuite, which runs with the defaults (every stage).
//!
//! A rule the engine did not evaluate (an expression it cannot compile or run, a stage that did not run, a list that was cut) is
//! **not evaluated**: never a pass, counted on its own, and its baseline line says so (`… | not evaluated`). A rule the instruction
//! names that the bundled rules do not have is a failure too. A panic while validating one document is that document's failure.
//!
//! The documents are validated on `EINVOICE_JOBS` threads (else the processors there are, at most 8); each thread compiles the
//! rules' XPath for its first document and uses it again for the next ones (`xmlcraft_schematron`'s per-thread cache).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use xmlcraft_einvoice::validate::{Options, RULE_SETS, Severity, Stage, Status, bundled_rules, validate};
use xmlcraft_syntax::{SyntaxKind, SyntaxNode, parse};

use crate::conformance::{Tally, fetch_archive, fetch_zip, read_baseline, suite_dir, write_baseline_of};
use crate::gates::root;
use crate::jsonschema::QuietPanics;

const SUITE_URL: &str = "https://github.com/itplr-kosit/xrechnung-testsuite/releases/download/v2026-08-31/xrechnung-3.0.2-testsuite-2026-08-31.zip";
const SUITE_SHA256: &str = "1e81ef7563e0fa04c0e0b0631318a7e0843a3c0beb57d83ef95ac0c4a095e3d7";
const SUITE_ARCHIVE: &str = "xrechnung-3.0.2-testsuite-2026-08-31.zip";
const SUITE_FOLDER: &str = "xrechnung-3.0.2-testsuite-2026-08-31";

const RULES_URL: &str = "https://github.com/itplr-kosit/xrechnung-schematron/archive/refs/tags/v2.6.0.tar.gz";
const RULES_SHA256: &str = "895872383bd380c9edcbe4c4ff973645df68102e3a797b84cd6b80280a3dd7f9";
const RULES_ARCHIVE: &str = "xrechnung-schematron-2.6.0.tar.gz";
const RULES_FOLDER: &str = "xrechnung-schematron-2.6.0";

/// The checks of the run, in the order they are printed.
const CHECKS: &[(&str, &str)] = &[
    ("valid", "testsuite instance: every stage passes, every rule evaluated"),
    ("fires", "the rule a schematron-invalid instruction names is reported"),
    ("quiet", "the rule a schematron-valid instruction names is not reported"),
];

/// The XML files under `dir`, as paths relative to it with `/`, sorted.
fn xml_files(dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for entry in fs::read_dir(&at).with_context(|| format!("reading {}", at.display()))? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "xml")
                && let Ok(relative) = path.strip_prefix(dir)
            {
                out.push(relative.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"));
            }
        }
    }
    out.sort();
    Ok(out)
}

// --- what a validation gives ------------------------------------------------------------------------------------------------

/// What one validation gave, as far as the measures need it.
#[derive(Debug, Default)]
struct Outcome {
    /// Why the document could not be judged at all (a panic).
    broken: Option<String>,
    /// How each stage came out.
    stages: Vec<(Stage, Status)>,
    /// The first fatal findings (for the details).
    fatal: Vec<String>,
    /// The rules reported, by stage, with the first message.
    reported: BTreeMap<(Stage, String), String>,
    /// The rules with a check that was not evaluated, by stage, with the reason.
    unevaluated: BTreeMap<(Stage, String), String>,
    /// Whether some findings or unevaluated checks were not listed (so a rule missing from the lists is not known to be quiet).
    cut: bool,
    not_evaluated_total: usize,
    elapsed: Duration,
}

fn run_validation(text: &str, resolver: &xmlcraft_resolve::Resolver, options: &Options<'_>) -> Outcome {
    let started = Instant::now();
    let report = catch_unwind(AssertUnwindSafe(|| validate(text, "", resolver, options)));
    let elapsed = started.elapsed();
    let Ok(report) = report else { return Outcome { broken: Some("PANIC".to_owned()), elapsed, ..Outcome::default() } };
    let mut outcome = Outcome {
        stages: report.stages.iter().map(|s| (s.stage, s.status.clone())).collect(),
        cut: report.findings_total > report.findings.len() || report.not_evaluated_total > report.not_evaluated.len(),
        not_evaluated_total: report.not_evaluated_total,
        elapsed,
        ..Outcome::default()
    };
    for f in &report.findings {
        if f.severity == Severity::Fatal && outcome.fatal.len() < 3 {
            outcome.fatal.push(format!("{} {}: {}", f.stage.key(), f.rule.as_deref().unwrap_or("-"), first_line(&f.message)));
        }
        if let Some(rule) = &f.rule {
            outcome.reported.entry((f.stage, rule.clone())).or_insert_with(|| first_line(&f.message));
        }
    }
    for n in &report.not_evaluated {
        if let Some(rule) = &n.rule {
            outcome.unevaluated.entry((n.stage, rule.clone())).or_insert_with(|| first_line(&n.reason));
        }
    }
    outcome
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    match line.char_indices().nth(160) {
        Some((at, _)) => format!("{}…", line.get(..at).unwrap_or(line)),
        None => line.to_owned(),
    }
}

/// The verdict on an instance that is valid: `Ok` when it passes, else the reason and whether it is "not evaluated".
fn judge_valid(outcome: &Outcome) -> Result<(), (String, bool)> {
    if let Some(broken) = &outcome.broken {
        return Err((broken.clone(), false));
    }
    for stage in [Stage::WellFormedness, Stage::Detection, Stage::Schema, Stage::En16931, Stage::Cius] {
        match outcome.stages.iter().find(|(s, _)| *s == stage).map(|(_, status)| status) {
            Some(Status::Passed) => {}
            Some(Status::Failed) => {
                let first = outcome.fatal.first().cloned().unwrap_or_else(|| "no finding listed".to_owned());
                return Err((format!("the {} stage failed: {first}", stage.key()), false));
            }
            Some(Status::NotRun(why)) => return Err((format!("the {} stage did not run: {why}", stage.key()), true)),
            Some(Status::Error(why)) => return Err((format!("the {} stage could not be carried out: {why}", stage.key()), true)),
            None => return Err((format!("no {} stage in the report", stage.key()), true)),
        }
    }
    if outcome.not_evaluated_total > 0 {
        let first = outcome.unevaluated.iter().next().map(|((_, rule), why)| format!(" (first: {rule}: {why})")).unwrap_or_default();
        return Err((format!("{} checks were not evaluated{first}", outcome.not_evaluated_total), true));
    }
    Ok(())
}

/// Whether `rule` of `stage` came out as expected (`fires`: reported; else not reported): `Ok`, or the reason and whether it is "not
/// evaluated". `known` is whether the bundled rules have the rule at all.
fn judge_rule(outcome: &Outcome, stage: Stage, rule: &str, fires: bool, known: bool) -> Result<(), (String, bool)> {
    if let Some(broken) = &outcome.broken {
        return Err((broken.clone(), false));
    }
    if !known {
        return Err((format!("the bundled {} rules have no rule {rule}", stage.key()), false));
    }
    match outcome.stages.iter().find(|(s, _)| *s == stage).map(|(_, status)| status) {
        Some(Status::Passed | Status::Failed) => {}
        Some(Status::NotRun(why) | Status::Error(why)) => return Err((format!("the {} stage did not run: {why}", stage.key()), true)),
        None => return Err((format!("no {} stage in the report", stage.key()), true)),
    }
    let key = (stage, rule.to_owned());
    if let Some(message) = outcome.reported.get(&key) {
        return if fires { Ok(()) } else { Err((format!("reported: {message}"), false)) };
    }
    if let Some(why) = outcome.unevaluated.get(&key) {
        return Err((format!("not evaluated: {why}"), true));
    }
    if outcome.cut {
        return Err(("not listed, and the lists of findings or unevaluated checks were cut".to_owned(), true));
    }
    if fires { Err(("not reported".to_owned(), false)) } else { Ok(()) }
}

// --- XML-MutaTe instructions ------------------------------------------------------------------------------------------------

/// The pseudo-attributes of a processing instruction's data, in order: `name="value"` (either quote, spaces around `=`), and a bare
/// `name` as a flag with no value. Text that is neither is skipped.
fn pseudo_attributes(data: &str) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut rest = data;
    loop {
        rest = rest.trim_start();
        let name_len = rest.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(rest.len());
        let Some(name) = rest.get(..name_len).filter(|n| !n.is_empty()) else { break };
        let after = rest.get(name_len..).unwrap_or_default().trim_start();
        let Some(value_part) = after.strip_prefix('=') else {
            out.push((name.to_owned(), None));
            rest = after;
            continue;
        };
        let value_part = value_part.trim_start();
        let Some(quote) = value_part.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            // `name=` with no quoted value: skip the name and go on.
            rest = value_part;
            continue;
        };
        let inner = value_part.get(1..).unwrap_or_default();
        let end = inner.find(quote).unwrap_or(inner.len());
        out.push((name.to_owned(), Some(inner.get(..end).unwrap_or_default().to_owned())));
        rest = inner.get(end.saturating_add(1)..).unwrap_or_default();
    }
    out
}

/// One `xmute` instruction: its pseudo-attributes and the byte range of the element it applies to (the next element sibling).
#[derive(Debug)]
struct Instruction {
    attributes: Vec<(String, Option<String>)>,
    target: Option<SyntaxNode>,
}

impl Instruction {
    fn get(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|(n, _)| n == name).and_then(|(_, v)| v.as_deref())
    }

    fn all(&self, name: &str) -> Vec<&str> {
        self.attributes.iter().filter(|(n, _)| n == name).filter_map(|(_, v)| v.as_deref()).collect()
    }
}

/// The `xmute` instructions of a document, in document order.
fn instructions(root: &SyntaxNode) -> Vec<Instruction> {
    let mut out = Vec::new();
    for pi in root.descendants().filter(|n| n.kind() == SyntaxKind::ProcessingInstruction) {
        let tokens: Vec<_> = pi.children_with_tokens().filter_map(|e| e.into_token()).collect();
        if !tokens.iter().any(|t| t.kind() == SyntaxKind::PiTarget && t.text() == "xmute") {
            continue;
        }
        let data: String = tokens.iter().filter(|t| t.kind() == SyntaxKind::PiText).map(|t| t.text()).collect();
        let mut target = pi.next_sibling();
        while let Some(node) = &target {
            if node.kind() == SyntaxKind::Element {
                break;
            }
            target = node.next_sibling();
        }
        out.push(Instruction { attributes: pseudo_attributes(&data), target });
    }
    out
}

fn range(node: &SyntaxNode) -> (usize, usize) {
    (usize::from(node.text_range().start()), usize::from(node.text_range().end()))
}

fn child(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxNode> {
    node.children().find(|n| n.kind() == kind)
}

/// The qualified name of an element (from its start tag) or of an attribute.
fn name_of(node: &SyntaxNode) -> Option<String> {
    let holder = if node.kind() == SyntaxKind::Element { child(node, SyntaxKind::StartTag)? } else { node.clone() };
    holder.children_with_tokens().filter_map(|e| e.into_token()).find(|t| t.kind() == SyntaxKind::Name).map(|t| t.text().to_owned())
}

/// The attribute `name` of the element (by its qualified name, or by its local name when no qualified name matches).
fn attribute(element: &SyntaxNode, name: &str) -> Option<SyntaxNode> {
    let tag = child(element, SyntaxKind::StartTag)?;
    let attributes: Vec<SyntaxNode> = tag.children().filter(|n| n.kind() == SyntaxKind::Attribute).collect();
    let local = |q: &str| q.rsplit(':').next().unwrap_or(q).to_owned();
    attributes
        .iter()
        .find(|a| name_of(a).as_deref() == Some(name))
        .or_else(|| attributes.iter().find(|a| name_of(a).map(|n| local(&n)) == Some(local(name))))
        .cloned()
}

fn escape(value: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' if !attribute => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
    out
}

/// `text` with the bytes `start..end` replaced by `with`; `None` when the range is not one of the text.
fn splice(text: &str, start: usize, end: usize, with: &str) -> Option<String> {
    Some(format!("{}{with}{}", text.get(..start)?, text.get(end..)?))
}

/// The element's content replaced by `content` (already escaped): between its tags, or, for an empty-element tag, the tag opened and
/// closed around it.
fn set_content(text: &str, element: &SyntaxNode, content: &str) -> Option<String> {
    let start_tag = child(element, SyntaxKind::StartTag)?;
    let (tag_start, tag_end) = range(&start_tag);
    match child(element, SyntaxKind::EndTag) {
        Some(end_tag) => splice(text, tag_end, range(&end_tag).0, content),
        None => {
            let tag = text.get(tag_start..tag_end)?;
            let open = tag.strip_suffix("/>")?.trim_end();
            splice(text, tag_start, tag_end, &format!("{open}>{content}</{}>", name_of(element)?))
        }
    }
}

/// The element's attribute `name` set to `value`: its value replaced, or the attribute added when the element has none.
fn set_attribute(text: &str, element: &SyntaxNode, name: &str, value: &str) -> Option<String> {
    let value = escape(value, true);
    match attribute(element, name) {
        Some(attr) => {
            let literal = child(&attr, SyntaxKind::AttrValue)?;
            let (start, end) = range(&literal);
            splice(text, start, end, &format!("\"{value}\""))
        }
        None => {
            let tag = child(element, SyntaxKind::StartTag)?;
            let name_token = tag.children_with_tokens().filter_map(|e| e.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
            let at = usize::from(name_token.text_range().end());
            splice(text, at, at, &format!(" {name}=\"{value}\""))
        }
    }
}

/// The text content of an element with no child elements (the raw text between its tags).
fn content_of<'t>(text: &'t str, element: &SyntaxNode) -> Option<&'t str> {
    let start = range(&child(element, SyntaxKind::StartTag)?).1;
    let end = range(&child(element, SyntaxKind::EndTag)?).0;
    text.get(start..end)
}

/// The variants an instruction makes of `text`: a label (empty for the only one) and the text, or why none can be made.
fn variants(text: &str, instruction: &Instruction) -> Result<Vec<(String, String)>, String> {
    let mutator = instruction.get("mutator").unwrap_or_default();
    if matches!(mutator, "identity" | "noop") {
        return Ok(vec![(String::new(), text.to_owned())]);
    }
    let Some(element) = &instruction.target else { return Err(format!("the {mutator} instruction is followed by no element")) };
    let lost = || format!("the {mutator} mutation could not be applied to the element that follows");
    let attributes = instruction.all("attribute");
    match mutator {
        "remove" if attributes.is_empty() => {
            let (start, end) = range(element);
            Ok(vec![(String::new(), splice(text, start, end, "<!-- removed by xmute -->").ok_or_else(lost)?)])
        }
        "remove" => {
            // Remove from the end so that the earlier ranges stay right.
            let mut found: Vec<(usize, usize)> = Vec::new();
            for name in &attributes {
                let attr = attribute(element, name).ok_or_else(|| format!("the element that follows has no attribute {name}"))?;
                found.push(range(&attr));
            }
            found.sort_unstable();
            found.dedup();
            let mut out = text.to_owned();
            for (start, end) in found.into_iter().rev() {
                out = splice(&out, start, end, "").ok_or_else(lost)?;
            }
            Ok(vec![(String::new(), out)])
        }
        "empty" => {
            // With `attribute`, the attribute is emptied (its value set to nothing), not the element. An attribute the element does not
            // have is the fixture's problem, reported as for `remove`, never added.
            let emptied = match attributes.first() {
                Some(name) => {
                    attribute(element, name).ok_or_else(|| format!("the element that follows has no attribute {name}"))?;
                    set_attribute(text, element, name, "")
                }
                None => set_content(text, element, ""),
            };
            Ok(vec![(String::new(), emptied.ok_or_else(lost)?)])
        }
        "code" => {
            let values = instruction.get("values").ok_or("a code instruction without values")?;
            let separator = instruction.get("separator").filter(|s| !s.is_empty()).unwrap_or(",");
            let trim = instruction.get("trim").is_none_or(|t| !t.eq_ignore_ascii_case("false"));
            let mut out = Vec::new();
            for (i, raw) in values.split(separator).enumerate() {
                let value = if trim { raw.trim() } else { raw };
                let label = format!(".{}", i.saturating_add(1));
                let variant = match attributes.first() {
                    Some(name) => set_attribute(text, element, name, value),
                    None => set_content(text, element, &escape(value, false)),
                };
                out.push((label, variant.ok_or_else(lost)?));
            }
            Ok(out)
        }
        "whitespace" => {
            // XML-MutaTe draws the whitespace at random; a fixed mix of space, tab and newline of its default length (5) stands for it.
            let length = instruction.get("length").and_then(|l| l.trim().parse::<usize>().ok()).unwrap_or(5).min(64);
            let whitespace: String = [' ', '\t', '\n'].iter().cycle().take(length).collect();
            let content = content_of(text, element).ok_or_else(lost)?;
            let positions = instruction.all("position").join(",").to_ascii_lowercase();
            let mut chosen: Vec<&str> =
                ["prefix", "suffix", "replace"].into_iter().filter(|p| positions.split(',').any(|q| q.trim() == *p)).collect();
            if chosen.is_empty() || positions.contains("mix") {
                chosen = vec!["prefix", "suffix", "replace"];
            }
            let mut out = Vec::new();
            for position in chosen {
                let new = match position {
                    "prefix" => format!("{whitespace}{content}"),
                    "suffix" => format!("{content}{whitespace}"),
                    _ => whitespace.clone(),
                };
                out.push((format!(".{position}"), set_content(text, element, &new).ok_or_else(lost)?));
            }
            Ok(out)
        }
        other => Err(format!("the mutator {other:?} is not supported by this runner")),
    }
}

/// The rules an instruction expects to be reported (`true`) or not (`false`): the stage of their rule set and the rule's id. An
/// unknown rule-set prefix is an error.
fn expectations(instruction: &Instruction) -> Result<Vec<(bool, Stage, String)>, String> {
    let mut out = Vec::new();
    for (name, fires) in [("schematron-invalid", true), ("schematron-valid", false)] {
        for list in instruction.all(name) {
            // The suite separates the rules with spaces and, in a few instructions, with commas.
            for item in list.split(|c: char| c.is_whitespace() || c == ',').filter(|i| !i.is_empty()) {
                let (prefix, rule) = item.split_once(':').ok_or_else(|| format!("{item}: no rule-set prefix"))?;
                let stage = match prefix {
                    "xrubl" | "xrcii" => Stage::Cius,
                    "cenubl" | "cencii" => Stage::En16931,
                    other => return Err(format!("{item}: unknown rule-set prefix {other:?}")),
                };
                out.push((fires, stage, rule.to_owned()));
            }
        }
    }
    Ok(out)
}

// --- the run ----------------------------------------------------------------------------------------------------------------

/// The ids of the checks of the bundled rule sets, by stage (both syntaxes together).
fn known_rules() -> Result<BTreeMap<Stage, BTreeSet<String>>> {
    let mut out: BTreeMap<Stage, BTreeSet<String>> = BTreeMap::new();
    for (name, path) in RULE_SETS {
        let stage = if name.starts_with("EN 16931") { Stage::En16931 } else { Stage::Cius };
        let schema = bundled_rules(path).map_err(anyhow::Error::msg)?;
        let checks = schema.compile_checks(Some("#ALL")).map_err(|e| anyhow::anyhow!("{name}: {}", e.message))?;
        out.entry(stage).or_default().extend(checks.into_iter().filter_map(|c| c.id));
    }
    Ok(out)
}

struct Run {
    tallies: BTreeMap<&'static str, Tally>,
    not_evaluated: BTreeMap<&'static str, usize>,
    failed: BTreeSet<String>,
    details: BTreeMap<String, String>,
}

impl Run {
    fn record(&mut self, check: &'static str, key: String, result: Result<(), (String, bool)>) {
        let tally = self.tallies.entry(check).or_default();
        tally.run += 1;
        match result {
            Ok(()) => tally.passed += 1,
            Err((why, unevaluated)) => {
                let id = if unevaluated {
                    *self.not_evaluated.entry(check).or_default() += 1;
                    format!("{check} | {key} | not evaluated")
                } else {
                    format!("{check} | {key}")
                };
                self.failed.insert(id.clone());
                self.details.insert(id, why);
            }
        }
    }
}

/// One document to validate: its text and the rule stages to run (`None`: every stage, the defaults).
struct Job {
    text: String,
    stages: Option<Vec<Stage>>,
    what: String,
}

/// How many documents are validated at once: `EINVOICE_JOBS`, else the processors there are, at most 8.
fn workers() -> usize {
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    std::env::var("EINVOICE_JOBS").ok().and_then(|j| j.trim().parse::<usize>().ok()).unwrap_or(available.min(8)).clamp(1, 64)
}

/// Validate every job on `workers` threads (each with its own resolver); the outcomes in the order of the jobs. A panic is caught
/// per document (`run_validation`), so a worker never dies with its share undone.
fn validate_all(jobs: &[Job], workers: usize) -> Vec<Outcome> {
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Outcome>>> = Mutex::new((0..jobs.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..workers.min(jobs.len()).max(1) {
            scope.spawn(|| {
                let resolver = xmlcraft_engine::einvoice::bundled_only_resolver();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = jobs.get(i) else { break };
                    let options = Options { stages: job.stages.clone(), ..Options::default() };
                    let outcome = run_validation(&job.text, &resolver, &options);
                    let finished = done.fetch_add(1, Ordering::Relaxed).saturating_add(1);
                    if finished.is_multiple_of(250) {
                        eprintln!("  … {finished} of {} validated", jobs.len());
                    }
                    let mut slots = results.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(slot) = slots.get_mut(i) {
                        *slot = Some(outcome);
                    }
                }
            });
        }
    });
    let slots = results.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    slots.into_iter().map(|o| o.unwrap_or_else(|| Outcome { broken: Some("not validated".to_owned()), ..Outcome::default() })).collect()
}

/// What a unit-test instruction is checked with: the job of each of its variants (with its label), or why none could be made.
struct Planned {
    at: String,
    expected: Vec<(bool, Stage, String)>,
    variants: Result<Vec<(String, usize)>, String>,
}

pub fn run(fetch: bool, write: bool, verbose: bool) -> Result<()> {
    let dir = suite_dir();
    let suite = dir.join(SUITE_FOLDER).join("instances");
    let unit = dir.join(RULES_FOLDER).join("test").join("instances");
    if fetch && !suite.exists() {
        fetch_zip(&dir, SUITE_URL, SUITE_SHA256, SUITE_ARCHIVE, SUITE_FOLDER)?;
    }
    if fetch && !unit.exists() {
        fetch_archive(&dir, RULES_URL, RULES_SHA256, RULES_ARCHIVE)?;
    }
    if !suite.exists() || !unit.exists() {
        eprintln!("einvoice is not fetched; run `cargo xtask conformance einvoice --fetch` (skipping)");
        return Ok(());
    }
    let instances = xml_files(&suite)?;
    let unit_files = xml_files(&unit)?;
    if instances.is_empty() || unit_files.is_empty() {
        bail!("{} or {} has no instances", suite.display(), unit.display());
    }
    let known = known_rules()?;

    // The jobs: every testsuite instance with the defaults, then the distinct variants of the unit tests with the rule stages their
    // instructions name (the unit tests judge named rules only; the testsuite is where every stage is measured).
    let mut jobs: Vec<Job> = Vec::new();
    for path in &instances {
        let bytes = fs::read(suite.join(path)).with_context(|| format!("reading {path}"))?;
        jobs.push(Job { text: String::from_utf8_lossy(&bytes).into_owned(), stages: None, what: path.clone() });
    }
    let mut planned: Vec<Planned> = Vec::new();
    let mut instructions_seen = 0usize;
    let mut without_expectation = 0usize;
    let mut broken_instructions: Vec<(String, String)> = Vec::new();
    for path in &unit_files {
        let bytes = fs::read(unit.join(path)).with_context(|| format!("reading {path}"))?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let root = parse(&text).syntax();
        // The same variant (every identity instruction of a file) is validated once.
        let mut seen: HashMap<(String, Vec<Stage>), usize> = HashMap::new();
        for (n, instruction) in instructions(&root).iter().enumerate() {
            instructions_seen += 1;
            let at = format!("{path} | xmute {}", n.saturating_add(1));
            let expected = match expectations(instruction) {
                Ok(e) if e.is_empty() => {
                    without_expectation += 1;
                    continue;
                }
                Ok(e) => e,
                Err(why) => {
                    broken_instructions.push((at, why));
                    continue;
                }
            };
            let stages: Vec<Stage> = expected.iter().map(|(_, s, _)| *s).collect::<BTreeSet<_>>().into_iter().collect();
            let variants = variants(&text, instruction).map(|made| {
                made.into_iter()
                    .map(|(label, variant)| {
                        let what = format!("{at}{label}");
                        let index = *seen.entry((variant.clone(), stages.clone())).or_insert_with(|| {
                            jobs.push(Job { text: variant, stages: Some(stages.clone()), what });
                            jobs.len() - 1
                        });
                        (label, index)
                    })
                    .collect()
            });
            planned.push(Planned { at, expected, variants });
        }
    }

    // A panic is a failure like any other, listed in the baseline, not a reason to stop (and not noise).
    let _quiet = QuietPanics::new();
    let started = Instant::now();
    let workers = workers();
    let outcomes = validate_all(&jobs, workers);
    let total_time = started.elapsed();
    let validations = outcomes.len();
    let suite_time: Duration = outcomes.iter().take(instances.len()).map(|o| o.elapsed).sum();
    let unit_time: Duration = outcomes.iter().skip(instances.len()).map(|o| o.elapsed).sum();
    let slowest = outcomes.iter().zip(&jobs).max_by_key(|(o, _)| o.elapsed).map(|(o, j)| (o.elapsed, j.what.clone()));

    let mut run = Run { tallies: BTreeMap::new(), not_evaluated: BTreeMap::new(), failed: BTreeSet::new(), details: BTreeMap::new() };
    for (path, outcome) in instances.iter().zip(&outcomes) {
        run.record("valid", path.clone(), judge_valid(outcome));
    }
    for (at, why) in broken_instructions {
        run.record("fires", format!("{at} | -"), Err((why, false)));
    }
    let variants_made = validations.saturating_sub(instances.len());
    for plan in &planned {
        match &plan.variants {
            Err(why) => {
                for (fires, _, rule) in &plan.expected {
                    run.record(if *fires { "fires" } else { "quiet" }, format!("{} | {rule}", plan.at), Err((why.clone(), false)));
                }
            }
            Ok(variants) => {
                for (label, index) in variants {
                    let fallback = Outcome { broken: Some("not validated".to_owned()), ..Outcome::default() };
                    let outcome = outcomes.get(*index).unwrap_or(&fallback);
                    for (fires, stage, rule) in &plan.expected {
                        let is_known = known.get(stage).is_some_and(|ids| ids.contains(rule));
                        let check = if *fires { "fires" } else { "quiet" };
                        run.record(check, format!("{}{label} | {rule}", plan.at), judge_rule(outcome, *stage, rule, *fires, is_known));
                    }
                }
            }
        }
    }

    println!(
        "einvoice (KoSIT XRechnung testsuite 2026-08-31: {} instances; XRechnung Schematron 2.6.0 unit tests: {} files, {instructions_seen} xmute \
         instructions, {variants_made} distinct variants):",
        instances.len(),
        unit_files.len()
    );
    for (check, what) in CHECKS {
        let t = run.tallies.get(check).map_or((0, 0), |t| (t.passed, t.run));
        println!("  {check:<7} {:>5} / {:<5} {:6.2}%  {what}", t.0, t.1, 100.0 * t.0 as f64 / t.1.max(1) as f64);
    }
    let (all, ok) = run.tallies.values().fold((0, 0), |(r, p), t| (r + t.run, p + t.passed));
    println!("  all     {ok:>5} / {all:<5} {:6.2}%", 100.0 * ok as f64 / all.max(1) as f64);
    let unevaluated: Vec<String> = CHECKS.iter().map(|(c, _)| format!("{c} {}", run.not_evaluated.get(c).copied().unwrap_or(0))).collect();
    println!("  not evaluated (counted as failures): {}", unevaluated.join(", "));
    if without_expectation > 0 {
        println!("  {without_expectation} xmute instructions name no rule (nothing to measure)");
    }
    let slowest = slowest.map(|(d, what)| format!("; slowest {:.2}s ({what})", d.as_secs_f64())).unwrap_or_default();
    println!(
        "  time: {:.1}s on {workers} threads for {validations} validations (validating: testsuite {:.1}s, unit tests {:.1}s){slowest}",
        total_time.as_secs_f64(),
        suite_time.as_secs_f64(),
        unit_time.as_secs_f64()
    );

    let baseline_path = root().join("xtask/baselines/einvoice.txt");
    let baseline = read_baseline(&baseline_path)?;
    if write {
        write_baseline_of(
            &baseline_path,
            &run.failed,
            "einvoice",
            "check per line (valid: the testsuite instance; fires and quiet: the unit-test file, its xmute instruction and variant, and \
             the rule; `not evaluated` when the engine could not evaluate it)",
        )?;
        println!("wrote {} ({} failing checks)", baseline_path.display(), run.failed.len());
        return Ok(());
    }
    let regressions: Vec<&String> = run.failed.difference(&baseline).collect();
    let fixed: Vec<&String> = baseline.difference(&run.failed).collect();
    for id in regressions.iter().take(200) {
        eprintln!("  NEW FAILURE {id}: {}", run.details.get(*id).map_or("", String::as_str));
    }
    for id in fixed.iter().take(200) {
        eprintln!("  now passes  {id}: remove it from xtask/baselines/einvoice.txt (or run with --write)");
    }
    if verbose {
        for id in run.failed.intersection(&baseline) {
            println!("  known       {id}: {}", run.details.get(id).map_or("", String::as_str));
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

    fn first(text: &str) -> Instruction {
        instructions(&parse(text).syntax()).into_iter().next().unwrap()
    }

    #[test]
    fn pseudo_attributes_are_read_across_lines_with_flags_and_spaces() {
        let attrs = pseudo_attributes(" mutator=\"code\"\n   values='a, b'  schema-valid schematron-valid = \"xrubl:BR-DE-2 xrubl:BR-DE-3\" ");
        assert_eq!(
            attrs,
            vec![
                ("mutator".to_owned(), Some("code".to_owned())),
                ("values".to_owned(), Some("a, b".to_owned())),
                ("schema-valid".to_owned(), None),
                ("schematron-valid".to_owned(), Some("xrubl:BR-DE-2 xrubl:BR-DE-3".to_owned())),
            ]
        );
        assert!(pseudo_attributes("").is_empty());
        assert_eq!(pseudo_attributes("a=\"unterminated").len(), 1);
        assert_eq!(pseudo_attributes("a= b=\"1\""), vec![("b".to_owned(), Some("1".to_owned()))]);
    }

    #[test]
    fn the_instruction_applies_to_the_next_element_sibling() {
        let text = "<r><?xmute mutator=\"remove\"?><!-- c -->\n<a x=\"1\">t</a><b/></r>";
        let i = first(text);
        assert_eq!(i.target.as_ref().and_then(name_of).as_deref(), Some("a"));
        let made = variants(text, &i).unwrap();
        assert_eq!(made.len(), 1);
        assert!(!made[0].1.contains("<a"), "{}", made[0].1);
        assert!(made[0].1.contains("<b/>"));
    }

    #[test]
    fn mutators_change_what_xml_mutate_documents() {
        let text = "<r><?xmute mutator=\"code\" values=\"1, 2 ,a&amp;b\"?><a u=\"k\">old</a></r>";
        let made: Vec<String> = variants(text, &first(text)).unwrap().into_iter().map(|(_, t)| t).collect();
        // `&amp;` stays as written in the instruction's data; the value is escaped again for the element.
        assert_eq!(made, [text.replace(">old<", ">1<"), text.replace(">old<", ">2<"), text.replace(">old<", ">a&amp;amp;b<")]);

        let text = "<r><?xmute mutator=\"code\" values=\"x\" attribute=\"u\" trim=\"false\"?><a u=\"k\">old</a></r>";
        assert_eq!(variants(text, &first(text)).unwrap()[0].1, text.replace("u=\"k\"", "u=\"x\""));
        let text = "<r><?xmute mutator=\"code\" values=\"x\" attribute=\"v\"?><a u=\"k\"/></r>";
        assert_eq!(variants(text, &first(text)).unwrap()[0].1, text.replace("<a u", "<a v=\"x\" u"));
        let text = "<r><?xmute mutator=\"code\" values=\"x| y\" separator=\"|\" trim=\"false\"?><a/></r>";
        let made: Vec<String> = variants(text, &first(text)).unwrap().into_iter().map(|(_, t)| t).collect();
        assert_eq!(made, [text.replace("<a/>", "<a>x</a>"), text.replace("<a/>", "<a> y</a>")]);

        let text = "<r><?xmute mutator=\"remove\" attribute=\"u\"?><a u=\"k\" w=\"1\">old</a></r>";
        assert_eq!(variants(text, &first(text)).unwrap()[0].1, text.replace("u=\"k\"", ""));
        let text = "<r><?xmute mutator=\"remove\" attribute=\"z\"?><a u=\"k\">old</a></r>";
        assert!(variants(text, &first(text)).is_err(), "a missing attribute is the fixture's problem, not a silent no-op");

        let text = "<r><?xmute mutator=\"empty\"?><a u=\"k\"><b>1</b>x</a></r>";
        assert_eq!(variants(text, &first(text)).unwrap()[0].1, text.replace("<b>1</b>x", ""));
        let text = "<r><?xmute mutator=\"empty\" attribute=\"u\"?><a u=\"k\">x</a></r>";
        assert_eq!(variants(text, &first(text)).unwrap()[0].1, text.replace("u=\"k\"", "u=\"\""), "an attribute is emptied, the element kept");
        let text = "<r><?xmute mutator=\"empty\" attribute=\"z\"?><a u=\"k\">x</a></r>";
        assert!(variants(text, &first(text)).is_err(), "emptying an attribute the element lacks is the fixture's problem, not an added attribute");

        let text = "<r><?xmute mutator=\"identity\"?><a/></r>";
        assert_eq!(variants(text, &first(text)).unwrap(), vec![(String::new(), text.to_owned())]);

        let text = "<r><?xmute mutator=\"whitespace\"?><a>DE1</a></r>";
        let made: Vec<String> = variants(text, &first(text)).unwrap().into_iter().map(|(_, t)| t).collect();
        assert_eq!(made, [text.replace("DE1", " \t\n \tDE1"), text.replace("DE1", "DE1 \t\n \t"), text.replace("DE1", " \t\n \t")]);

        let text = "<r><?xmute mutator=\"shuffle\"?><a/></r>";
        assert!(variants(text, &first(text)).is_err());
        let text = "<r><a/><?xmute mutator=\"remove\"?></r>";
        assert!(variants(text, &first(text)).is_err(), "no element follows");
    }

    #[test]
    fn expectations_name_a_rule_set_and_a_rule() {
        let text =
            "<r><?xmute mutator=\"identity\" schematron-invalid=\"xrubl:BR-DE-1 cencii:BR-CO-10\" schematron-valid=\"xrcii:BR-DE-2\"?><a/></r>";
        assert_eq!(
            expectations(&first(text)).unwrap(),
            vec![
                (true, Stage::Cius, "BR-DE-1".to_owned()),
                (true, Stage::En16931, "BR-CO-10".to_owned()),
                (false, Stage::Cius, "BR-DE-2".to_owned())
            ]
        );
        let text = "<r><?xmute mutator=\"identity\" schematron-valid=\"xrcii:BR-TMP-3,xrcii:PEPPOL-EN16931-R120, xrubl:BR-DE-1\"?><a/></r>";
        let rules: Vec<String> = expectations(&first(text)).unwrap().into_iter().map(|(_, _, r)| r).collect();
        assert_eq!(rules, ["BR-TMP-3", "PEPPOL-EN16931-R120", "BR-DE-1"], "rules separated by commas too");
        let text = "<r><?xmute mutator=\"identity\" schematron-invalid=\"peppol:R1\"?><a/></r>";
        assert!(expectations(&first(text)).is_err());
        let text = "<r><?xmute mutator=\"identity\" schematron-invalid=\"BR-DE-1\"?><a/></r>";
        assert!(expectations(&first(text)).is_err());
    }

    fn outcome(cius: Status) -> Outcome {
        let stages = vec![
            (Stage::WellFormedness, Status::Passed),
            (Stage::Detection, Status::Passed),
            (Stage::Schema, Status::Passed),
            (Stage::En16931, Status::Passed),
            (Stage::Cius, cius),
        ];
        Outcome { stages, ..Outcome::default() }
    }

    #[test]
    fn an_unevaluated_rule_is_never_a_pass() {
        let mut o = outcome(Status::Failed);
        o.reported.insert((Stage::Cius, "BR-DE-1".to_owned()), "m".to_owned());
        o.unevaluated.insert((Stage::Cius, "BR-DE-2".to_owned()), "no function".to_owned());
        assert_eq!(judge_rule(&o, Stage::Cius, "BR-DE-1", true, true), Ok(()));
        assert!(judge_rule(&o, Stage::Cius, "BR-DE-1", false, true).is_err_and(|(_, n)| !n), "a reported rule is not quiet");
        assert!(judge_rule(&o, Stage::En16931, "BR-DE-1", true, true).is_err(), "the rule of another stage does not count");
        assert!(judge_rule(&o, Stage::Cius, "BR-DE-2", true, true).is_err_and(|(_, n)| n));
        assert!(judge_rule(&o, Stage::Cius, "BR-DE-2", false, true).is_err_and(|(_, n)| n), "unevaluated is not quiet either");
        assert!(judge_rule(&o, Stage::Cius, "BR-DE-3", true, true).is_err_and(|(_, n)| !n));
        assert_eq!(judge_rule(&o, Stage::Cius, "BR-DE-3", false, true), Ok(()));
        assert!(judge_rule(&o, Stage::Cius, "BR-DE-3", false, false).is_err(), "a rule the bundle lacks is never quiet");
        o.cut = true;
        assert!(judge_rule(&o, Stage::Cius, "BR-DE-3", false, true).is_err_and(|(_, n)| n), "cut lists prove nothing");

        let o = outcome(Status::NotRun("no CIUS".to_owned()));
        assert!(judge_rule(&o, Stage::Cius, "BR-DE-3", false, true).is_err_and(|(_, n)| n));
        let o = Outcome { broken: Some("PANIC".to_owned()), ..outcome(Status::Passed) };
        assert!(judge_rule(&o, Stage::Cius, "BR-DE-3", false, true).is_err());
    }

    #[test]
    fn a_valid_instance_passes_only_when_every_stage_ran_and_every_check_was_evaluated() {
        assert_eq!(judge_valid(&outcome(Status::Passed)), Ok(()));
        assert!(judge_valid(&outcome(Status::Failed)).is_err_and(|(_, n)| !n));
        assert!(judge_valid(&outcome(Status::NotRun("x".to_owned()))).is_err_and(|(_, n)| n));
        assert!(judge_valid(&outcome(Status::Error("x".to_owned()))).is_err_and(|(_, n)| n));
        let mut o = outcome(Status::Passed);
        o.not_evaluated_total = 1;
        assert!(judge_valid(&o).is_err_and(|(_, n)| n));
        let mut o = outcome(Status::Passed);
        o.stages.retain(|(s, _)| *s != Stage::Schema);
        assert!(judge_valid(&o).is_err(), "a stage missing from the report is not a pass");
        assert!(judge_valid(&Outcome { broken: Some("PANIC".to_owned()), ..outcome(Status::Passed) }).is_err());
    }

    #[test]
    fn a_check_that_fails_is_listed_and_says_whether_it_was_evaluated() {
        let mut run = Run { tallies: BTreeMap::new(), not_evaluated: BTreeMap::new(), failed: BTreeSet::new(), details: BTreeMap::new() };
        run.record("fires", "f | xmute 1 | R".to_owned(), Ok(()));
        run.record("fires", "f | xmute 2 | R".to_owned(), Err(("not reported".to_owned(), false)));
        run.record("quiet", "f | xmute 3 | R".to_owned(), Err(("no function".to_owned(), true)));
        assert_eq!(run.failed.iter().cloned().collect::<Vec<_>>(), ["fires | f | xmute 2 | R", "quiet | f | xmute 3 | R | not evaluated"]);
        assert_eq!(run.not_evaluated.get("quiet"), Some(&1));
        assert_eq!(run.tallies.get("fires").map(|t| (t.passed, t.run)), Some((1, 2)));
    }

    #[test]
    fn xml_files_are_found_in_subfolders_with_forward_slashes() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        for f in ["a/b/x.xml", "y.xml", "a/readme.md"] {
            fs::write(dir.path().join(f), "<r/>").unwrap();
        }
        assert_eq!(xml_files(dir.path()).unwrap(), ["a/b/x.xml", "y.xml"]);
    }
}
