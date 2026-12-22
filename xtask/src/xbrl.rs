//! The XBRL 2.1 conformance suite of XBRL International, as far as it covers what XmlCraft does: instances, with the taxonomies
//! they name. Each variation says whether its instance is valid; XmlCraft says invalid when a finding is an error or a
//! calculation that does not add up (which the app shows as a warning: the document itself is in order).
//!
//! The suite is downloaded (its SHA-256 checked) into `conformance/xbrl` and never committed: © XBRL International,
//! <https://www.xbrl.org/legal/>. Variations without an instance check taxonomies on their own, which XmlCraft does not do: they are
//! counted and not run. Nothing is read from the network and nothing outside the suite.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use xmlcraft_resolve::{Environment, FileAccess, FixedClock, NoBuffers, Policy, Resolver};
use xmlcraft_text::encoding::{decode, sniff};
use xmlcraft_xsd::dom::{self, Dom, El};

use crate::conformance::{fetch_zip, read_baseline, suite_dir, write_baseline_of};
use crate::gates::root;

const URL: &str = "https://www.xbrl.org/2025/XBRL-CONF-2025-07-16.zip";
const SHA256: &str = "00462b833fd064108d0781c601bf2b186db9b85ef950030df9db3ef2f68455e9";
const ARCHIVE: &str = "XBRL-CONF-2025-07-16.zip";
const FOLDER: &str = "XBRL-CONF-2025-07-16";
/// No file of the suite is larger.
const MAX_FILE: u64 = 16 * 1024 * 1024;

/// One variation that has an instance.
struct Variation {
    /// The test case file and the variation's id: the name of the test.
    name: String,
    /// The folder of the suite (`300-instance`).
    group: String,
    instances: Vec<PathBuf>,
    valid: bool,
}

/// Reads the files of the suite and no others.
struct SuiteFiles(PathBuf);

impl FileAccess for SuiteFiles {
    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        read_within(&self.0, Path::new(path))
    }
}

fn read_within(suite: &Path, path: &Path) -> Result<Vec<u8>, String> {
    let real = path.canonicalize().map_err(|e| e.to_string())?;
    if !real.starts_with(suite) {
        return Err("it is outside the suite".to_owned());
    }
    if std::fs::metadata(&real).map_err(|e| e.to_string())?.len() > MAX_FILE {
        return Err("it is too large".to_owned());
    }
    std::fs::read(real).map_err(|e| e.to_string())
}

/// A file of the suite as a document tree.
fn tree(suite: &Path, path: &Path) -> Result<Dom> {
    let bytes = read_within(suite, path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    let text = decode(&bytes, &sniff(&bytes)).text;
    Ok(dom::build(&xmlcraft_syntax::parse(&text).syntax()))
}

fn attr<'a>(el: &'a El, name: &str) -> Option<&'a str> {
    el.attrs.iter().find(|a| a.namespace.is_none() && a.local == name).map(|a| a.value.as_str())
}

fn children<'a>(tree: &'a Dom, el: &'a El, local: &'a str) -> impl Iterator<Item = &'a El> + 'a {
    el.children.iter().filter_map(|i| tree.elements.get(*i)).filter(move |c| c.local == local)
}

/// The variations of the suite that have an instance, and how many have none.
fn variations(suite: &Path) -> Result<(Vec<Variation>, usize)> {
    let index = tree(suite, &suite.join("xbrl.xml"))?;
    let top = index.elements.first().context("the suite's index is empty")?;
    let mut found = Vec::new();
    let mut without = 0;
    for case in children(&index, top, "testcase") {
        let uri = attr(case, "uri").context("a test case without a uri")?;
        let path = suite.join(uri);
        let folder = path.parent().context("a test case outside a folder")?.to_path_buf();
        let document = tree(suite, &path)?;
        for variation in document.elements.iter().filter(|e| e.local == "variation") {
            let id = attr(variation, "id").unwrap_or_default();
            let instances: Vec<PathBuf> = children(&document, variation, "data")
                .flat_map(|data| children(&document, data, "instance"))
                .filter(|i| attr(i, "readMeFirst") == Some("true"))
                .filter_map(|i| document.all_text.get(i.deep.clone()))
                .map(|name| folder.join(name.trim()))
                .collect();
            if instances.is_empty() {
                without += 1;
                continue;
            }
            let expected = children(&document, variation, "result").next().and_then(|r| attr(r, "expected"));
            let valid = match expected {
                Some("valid") => true,
                Some("invalid") => false,
                other => bail!("{uri} {id}: the expected result is {other:?}"),
            };
            let group = uri.split('/').nth(1).unwrap_or(uri).to_owned();
            found.push(Variation { name: format!("{uri}#{id}"), group, instances, valid });
        }
    }
    Ok((found, without))
}

/// Why XmlCraft calls the instance invalid; `None` when it has no error.
fn error_of(suite: &Path, instance: &Path) -> Option<String> {
    let bytes = match read_within(suite, instance) {
        Ok(bytes) => bytes,
        Err(why) => return Some(format!("not read: {why}")),
    };
    let text = decode(&bytes, &sniff(&bytes)).text;
    let environment = Environment {
        buffers: Arc::new(NoBuffers),
        files: Arc::new(SuiteFiles(suite.to_path_buf())),
        fetcher: None,
        cache: None,
        clock: Arc::new(FixedClock(0)),
    };
    let resolver = Resolver::new(environment, Policy { auto_download: false, ..Policy::default() }, &[]);
    match xmlcraft_engine::xbrl::report(&text, &instance.to_string_lossy(), &resolver, "en") {
        Err(why) => Some(why),
        Ok(report) => report
            .findings
            .iter()
            .find(|f| f.level == xmlcraft_xbrl::Level::Error || f.code == "xbrl.calculation-inconsistent")
            .map(|f| f.code.to_owned()),
    }
}

pub(crate) fn run(fetch: bool, write: bool, verbose: bool) -> Result<()> {
    let dir = suite_dir().join("xbrl");
    let unpacked = dir.join(FOLDER);
    if fetch && !unpacked.join("xbrl.xml").exists() {
        fetch_zip(&dir, URL, SHA256, ARCHIVE, "")?;
    }
    if !unpacked.join("xbrl.xml").exists() {
        eprintln!("xbrl is not fetched; run `cargo xtask conformance xbrl --fetch` (skipping)");
        return Ok(());
    }
    let suite = unpacked.canonicalize().with_context(|| format!("reading {}", unpacked.display()))?;
    let (variations, without) = variations(&suite)?;
    if variations.is_empty() {
        bail!("no variation with an instance was found in the suite");
    }
    // (By folder: valid ones accepted, of how many; invalid ones refused, of how many.)
    let mut counts: BTreeMap<String, [usize; 4]> = BTreeMap::new();
    let mut failed = BTreeSet::new();
    let mut details: BTreeMap<String, String> = BTreeMap::new();
    for variation in &variations {
        let error = variation.instances.iter().find_map(|i| error_of(&suite, i));
        let passed = variation.valid == error.is_none();
        let count = counts.entry(variation.group.clone()).or_default();
        let (ok, all) = if variation.valid { (0, 1) } else { (2, 3) };
        if let Some(n) = count.get_mut(all) {
            *n += 1;
        }
        if passed {
            if let Some(n) = count.get_mut(ok) {
                *n += 1;
            }
        } else {
            failed.insert(variation.name.clone());
            details.insert(variation.name.clone(), error.map_or_else(|| "no error found".to_owned(), |e| format!("refused: {e}")));
        }
    }
    println!("xbrl (XBRL 2.1 conformance suite of 2025-07-16, variations that have an instance):");
    let mut total = [0usize; 4];
    for (group, count) in &counts {
        let [valid_ok, valid, invalid_ok, invalid] = *count;
        println!("  {group:<20} valid accepted {valid_ok:>3}/{valid:<3}  invalid refused {invalid_ok:>3}/{invalid:<3}");
        for (t, c) in total.iter_mut().zip(count) {
            *t += c;
        }
    }
    let [valid_ok, valid, invalid_ok, invalid] = total;
    let (passed, all) = (valid_ok + invalid_ok, valid + invalid);
    println!("  total: valid accepted {valid_ok}/{valid}, invalid refused {invalid_ok}/{invalid}, {passed}/{all} passed");
    println!("  {without} variations without an instance are not run");

    let baseline_path = root().join("xtask/baselines/xbrl.txt");
    if write {
        write_baseline_of(&baseline_path, &failed, "xbrl", "variation per line (test case file#id)")?;
        println!("wrote {} ({} failing tests)", baseline_path.display(), failed.len());
        return Ok(());
    }
    let baseline = read_baseline(&baseline_path)?;
    let regressions: Vec<&String> = failed.difference(&baseline).collect();
    let fixed: Vec<&String> = baseline.difference(&failed).collect();
    for name in &regressions {
        eprintln!("  NEW FAILURE {name}: {}", details.get(*name).map_or("", String::as_str));
    }
    for name in &fixed {
        eprintln!("  now passes  {name}: remove it from xtask/baselines/xbrl.txt (or run with --write)");
    }
    if verbose {
        for name in failed.intersection(&baseline) {
            println!("  known       {name}: {}", details.get(name).map_or("", String::as_str));
        }
    }
    if !regressions.is_empty() || !fixed.is_empty() {
        bail!("{} new failure(s), {} fixed test(s) not yet removed from the baseline", regressions.len(), fixed.len());
    }
    println!("  baseline holds: {} known failures", baseline.len());
    Ok(())
}
