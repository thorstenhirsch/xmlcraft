//! The XSLT stylesheet a document names: `<?xml-stylesheet type="text/xsl" href="style.xsl"?>` before its root element (what F10 uses when
//! no stylesheet is chosen); transformations on a worker thread; and what a stylesheet's `xsl:include`, `xsl:import` and `document()`
//! read through ([`ResolverFiles`]).

use std::path::Path;
use std::sync::Arc;

use xmlcraft_query::{Sources, TransformError, Transformed, XsltFile, XsltFiles};
use xmlcraft_resolve::{Budget, Request, Resolver};
use xmlcraft_syntax::{SyntaxKind, SyntaxNode, parse};

use crate::worker::Worker;

/// The value of a pseudo-attribute in the text of a processing instruction.
fn pseudo(text: &str, name: &str) -> Option<String> {
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        let name_end = rest.find(|c: char| c == '=' || c.is_whitespace())?;
        let (found, after) = rest.split_at_checked(name_end)?;
        let value_part = after.trim_start().strip_prefix('=')?.trim_start();
        let quote = value_part.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, remainder) = value_part.get(1..)?.split_once(quote)?;
        if found == name {
            return Some(decode(value));
        }
        rest = remainder;
    }
}

fn decode(value: &str) -> String {
    xmlcraft_syntax::decode_references(value)
}

/// The `href` of the first `xml-stylesheet` instruction before the root element whose `type` is an XSLT one (or has none), and
/// that is not an `alternate` or a CSS style sheet.
pub fn stylesheet_named(root: &SyntaxNode, text: &str) -> Option<String> {
    for node in root.children() {
        if node.kind() == SyntaxKind::Element {
            break;
        }
        if node.kind() != SyntaxKind::ProcessingInstruction {
            continue;
        }
        let range = usize::from(node.text_range().start())..usize::from(node.text_range().end());
        let Some(pi) = text.get(range) else { continue };
        let Some(body) = pi.strip_prefix("<?xml-stylesheet").filter(|rest| rest.starts_with(char::is_whitespace)) else { continue };
        let body = body.strip_suffix("?>").unwrap_or(body);
        if pseudo(body, "alternate").as_deref() == Some("yes") {
            continue;
        }
        let xslt_type = match pseudo(body, "type").as_deref() {
            None => true,
            Some(t) => matches!(t.to_ascii_lowercase().as_str(), "text/xsl" | "text/xml" | "application/xml" | "application/xslt+xml"),
        };
        if xslt_type && let Some(href) = pseudo(body, "href").filter(|h| !h.trim().is_empty()) {
            return Some(href);
        }
    }
    None
}

/// [`stylesheet_named`] for a text.
pub fn stylesheet_of(text: &str) -> Option<String> {
    let parsed = parse(text);
    stylesheet_named(&parsed.syntax(), text)
}

/// Reads the files a stylesheet names through a [`Resolver`]: the open documents (as they are being edited), the catalogs and
/// files, never the web ([`Request::local_only`]). One [`Budget`] for all the files of one [`sources`].
pub struct ResolverFiles {
    resolver: Resolver,
    budget: std::sync::Mutex<Budget>,
}

impl XsltFiles for ResolverFiles {
    fn read(&self, href: &str, base: &str) -> Result<XsltFile, String> {
        if base.is_empty() && !(Path::new(href).is_absolute() || href.contains("://")) {
            return Err("there is no place to look from: save the stylesheet, or give it as a file".to_owned());
        }
        // (A poisoned lock still holds a budget: what was spent stays spent.)
        let mut budget = self.budget.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.resolver
            .resolve(&Request::uri(href, base).local_only(), &mut budget)
            .map(|r| XsltFile { location: r.location, bytes: r.bytes })
            .map_err(|f| f.message)
    }
}

/// Where a stylesheet and its document are (their paths, when they are files), reading what the stylesheet names through
/// `resolver`.
pub fn sources(resolver: Resolver, stylesheet: Option<&Path>, document: Option<&Path>) -> Sources {
    let location = |path: Option<&Path>| path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    Sources {
        stylesheet: location(stylesheet),
        document: location(document),
        files: Some(Arc::new(ResolverFiles { resolver, budget: std::sync::Mutex::new(Budget::default()) })),
    }
}

/// One request: a stylesheet applied to a document.
#[derive(Clone, Debug)]
pub struct XsltJob {
    /// Told back in the outcome, so that the caller can tell a result it still waits for from one it gave up on.
    pub serial: u64,
    pub xml: String,
    pub xslt: String,
    /// Values for the global parameters of the stylesheet.
    pub params: Vec<xmlcraft_query::Param>,
    /// Where the stylesheet and the document are, and what reads the files the stylesheet names.
    pub sources: Sources,
    /// Profile the transformation (`xmlcraft_query::xslt_profile`) instead of only running it.
    pub profile: bool,
    /// Also say where the places of the result came from (`xmlcraft_query::transform_mapped`); ignored when profiling.
    pub map: bool,
}

/// What came of a request.
#[derive(Clone, Debug)]
pub struct XsltOutcome {
    pub serial: u64,
    pub result: Result<Transformed, TransformError>,
    /// The profile, when one was asked for.
    pub profile: Option<Box<xmlcraft_query::XsltProfile>>,
    /// Where the places of the result came from, when that was asked for.
    pub mapping: Option<Arc<xmlcraft_query::BackMapping>>,
}

/// Applies stylesheets on a worker thread: what the Transform window waits for.
pub struct XsltRunner {
    worker: Worker<XsltJob, XsltOutcome>,
}

/// How long a profiled transformation may take.
const PROFILE_MS: u64 = 120_000;

fn run(job: XsltJob) -> XsltOutcome {
    let serial = job.serial;
    if job.profile {
        let limits = xmlcraft_query::Limits { max_millis: Some(PROFILE_MS), ..xmlcraft_query::Limits::default() };
        return match crate::guard(|| xmlcraft_query::xslt_profile_from(&job.xml, &job.xslt, &job.params, &job.sources, &limits)) {
            Ok(p) => {
                let result = match (&p.profile.result, &p.output) {
                    (Ok(_), Some(text)) => Ok(Transformed {
                        text: text.clone(),
                        method: p.method,
                        items: p.profile.result.as_ref().map_or(0, |r| r.count),
                        messages: Vec::new(),
                        messages_dropped: 0,
                        documents: Vec::new(),
                    }),
                    (Err(e), _) => Err(TransformError { message: e.message.clone() }),
                    (Ok(_), None) => Err(TransformError { message: "the result has no text".to_owned() }),
                };
                XsltOutcome { serial, result, profile: Some(Box::new(p)), mapping: None }
            }
            Err(panic) => {
                log::error!("a profiled transformation failed: {panic}");
                XsltOutcome {
                    serial,
                    result: Err(TransformError { message: "the profiler failed (a bug); nothing was changed".to_owned() }),
                    profile: None,
                    mapping: None,
                }
            }
        };
    }
    let transformed = crate::guard(|| match job.map {
        true => xmlcraft_query::transform_mapped(&job.xml, &job.xslt, &job.params, &job.sources, xmlcraft_query::MAX_MAPPED_ENTRIES)
            .map(|mapping| (mapping.result.clone(), Some(Arc::new(mapping)))),
        false => xmlcraft_query::transform_from(&job.xml, &job.xslt, &job.params, &job.sources).map(|done| (done, None)),
    });
    let (result, mapping) = match transformed {
        Ok(Ok((done, mapping))) => (Ok(done), mapping),
        Ok(Err(e)) => (Err(e), None),
        Err(panic) => {
            log::error!("a transformation failed: {panic}");
            (Err(TransformError { message: "the transformation failed (a bug); nothing was changed".to_owned() }), None)
        }
    };
    XsltOutcome { serial, result, profile: None, mapping }
}

impl XsltRunner {
    pub fn new() -> Self {
        Self { worker: Worker::new("xslt transformation", run) }
    }

    /// A runner with no thread: `submit` transforms at once.
    pub fn inline() -> Self {
        Self { worker: Worker::inline(run) }
    }

    pub fn on_done(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.worker.on_done(notify);
    }

    pub fn submit(&self, job: XsltJob) {
        self.worker.submit(0, job);
    }

    pub fn poll(&self) -> Vec<XsltOutcome> {
        self.worker.poll().into_iter().map(|(_, outcome)| outcome).collect()
    }
}

impl Default for XsltRunner {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stylesheet_is_applied_on_a_worker_and_the_outcome_says_which_request_it_is_for() {
        let runner = XsltRunner::inline();
        let xsl = "<xsl:stylesheet version=\"3.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\"><xsl:template match=\"/\"><n><xsl:value-of select=\"count(//i)\"/></n></xsl:template></xsl:stylesheet>";
        runner.submit(XsltJob {
            serial: 4,
            xml: "<r><i/><i/></r>".to_owned(),
            xslt: xsl.to_owned(),
            params: Vec::new(),
            sources: Sources::default(),
            profile: false,
            map: false,
        });
        runner.submit(XsltJob {
            serial: 5,
            xml: "<r>".to_owned(),
            xslt: xsl.to_owned(),
            params: Vec::new(),
            sources: Sources::default(),
            profile: false,
            map: false,
        });
        let outcomes = runner.poll();
        assert_eq!(outcomes.iter().map(|o| o.serial).collect::<Vec<_>>(), [4, 5]);
        assert_eq!(outcomes[0].result.as_ref().expect("transforms").text, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<n>2</n>");
        assert!(outcomes[1].result.is_err());
        assert!(outcomes.iter().all(|o| o.profile.is_none() && o.mapping.is_none()));
    }

    #[test]
    fn where_the_result_came_from_is_said_when_asked_for() {
        let runner = XsltRunner::inline();
        let xsl = "<xsl:stylesheet version=\"3.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\"><xsl:template match=\"/\"><n><xsl:value-of select=\"count(//i)\"/></n></xsl:template></xsl:stylesheet>";
        runner.submit(XsltJob {
            serial: 8,
            xml: "<r><i/><i/></r>".to_owned(),
            xslt: xsl.to_owned(),
            params: Vec::new(),
            sources: Sources::default(),
            profile: false,
            map: true,
        });
        let outcomes = runner.poll();
        let mapping = outcomes[0].mapping.as_ref().expect("mapped");
        assert_eq!(mapping.result, *outcomes[0].result.as_ref().expect("transforms"));
        assert!(!mapping.entries.is_empty());
    }

    #[test]
    fn a_profile_is_made_when_asked_for_and_its_output_is_the_result() {
        let runner = XsltRunner::inline();
        let xsl = "<xsl:stylesheet version=\"3.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\"><xsl:template match=\"/\"><n><xsl:value-of select=\"count(//i)\"/></n></xsl:template></xsl:stylesheet>";
        runner.submit(XsltJob {
            serial: 6,
            xml: "<r><i/><i/></r>".to_owned(),
            xslt: xsl.to_owned(),
            params: Vec::new(),
            sources: Sources::default(),
            profile: true,
            map: false,
        });
        runner.submit(XsltJob {
            serial: 7,
            xml: "<r>".to_owned(),
            xslt: xsl.to_owned(),
            params: Vec::new(),
            sources: Sources::default(),
            profile: true,
            map: false,
        });
        let outcomes = runner.poll();
        assert_eq!(outcomes[0].result.as_ref().expect("transforms").text, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<n>2</n>");
        let profile = outcomes[0].profile.as_ref().expect("profiled");
        assert!(profile.templates.iter().any(|t| t.template.pattern.as_deref() == Some("/") && t.hits == 1));
        assert!(outcomes[1].result.is_err());
    }

    #[test]
    fn the_first_xslt_stylesheet_before_the_root_is_the_one_named() {
        let named = |pi: &str| stylesheet_of(&format!("<?xml version=\"1.0\"?>\n{pi}\n<r/>"));
        assert_eq!(named("<?xml-stylesheet type=\"text/xsl\" href=\"a.xsl\"?>").as_deref(), Some("a.xsl"));
        assert_eq!(named("<?xml-stylesheet href='b.xslt'?>").as_deref(), Some("b.xslt"), "no type: taken for XSLT");
        assert_eq!(named("<?xml-stylesheet type=\"text/css\" href=\"c.css\"?>"), None);
        assert_eq!(named("<?xml-stylesheet type=\"text/xsl\" href=\"d.xsl\" alternate=\"yes\"?>"), None);
        assert_eq!(
            named("<?xml-stylesheet type=\"text/css\" href=\"c.css\"?><?xml-stylesheet type=\"application/xslt+xml\" href=\"e&amp;f.xsl\"?>")
                .as_deref(),
            Some("e&f.xsl")
        );
        assert_eq!(named("<?xml-stylesheet type=\"text/xsl\"?>"), None, "no href");
        assert_eq!(stylesheet_of("<r/><?xml-stylesheet href=\"x.xsl\"?>"), None, "after the root it is not a prolog instruction");
        assert_eq!(stylesheet_of(""), None);
    }
}
