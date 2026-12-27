//! Generating: a document from a schema, and a schema from documents. The work behind the Generate Sample and Generate Schema dialogs,
//! which run on a worker thread so that the window does not wait, and behind the tool `xml_sample`.

use std::sync::Arc;

use xmlcraft_dtd::{Dtd, LoadRequest, Loaded, SubsetLoader, doctype_parts, read_doctype};
use xmlcraft_infer::{Generated, Options as InferOptions, infer};
use xmlcraft_resolve::Resolver;
use xmlcraft_sample::{Options as SampleOptions, QName, dtd_roots, sample_from_dtd, sample_from_schema, schema_roots};
use xmlcraft_syntax::{Severity, SyntaxNode, parse};
use xmlcraft_text::Buffer;
use xmlcraft_validate::{SchemaHint, load_hinted, root_namespace, schema_hints};
use xmlcraft_xsd::schema::Schema;
use xmlcraft_xsd::{ResolvingLoader, XSD_NAMESPACE, assemble, dom, load};

use crate::validation::{OpenDocuments, ResolverFactory};
use crate::worker::Worker;

/// The most problems of a schema that are named when it is refused.
const MAX_REPORTED: usize = 5;

/// What a grammar is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrammarKind {
    Xsd,
    Dtd,
}

impl GrammarKind {
    pub fn name(self) -> &'static str {
        match self {
            GrammarKind::Xsd => "xsd",
            GrammarKind::Dtd => "dtd",
        }
    }
}

/// What kind of grammar `text` is: an XML Schema when it is well-formed and its root element is `schema` of the XML Schema namespace,
/// else a DTD.
pub fn grammar_kind(text: &str) -> GrammarKind {
    let parsed = parse(text);
    if parsed.diagnostics().iter().any(|d| d.severity() == Severity::Error) {
        return GrammarKind::Dtd;
    }
    let tree = dom::build(&parsed.syntax());
    if tree.elements.first().is_some_and(|root| root.local == "schema" && root.namespace.as_deref() == Some(XSD_NAMESPACE)) {
        GrammarKind::Xsd
    } else {
        GrammarKind::Dtd
    }
}

/// A sample document, and what it was made from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SampleDone {
    pub kind: GrammarKind,
    pub text: String,
    /// What could not be made as asked.
    pub warnings: Vec<String>,
    /// The element the document starts with.
    pub root: Option<String>,
    /// The elements it could start with (a namespaced name is `{namespace}name`).
    pub roots: Vec<String>,
    /// When the sample was made from the grammar a document names (and not from a grammar itself): what names it.
    pub grammar: Option<String>,
    /// Where that document says the XML Schema of its root element is, as it writes it.
    pub schema_location: Option<String>,
}

/// `{namespace}local` or `local` as a name.
fn qname_of(text: &str) -> QName {
    match text.strip_prefix('{').and_then(|rest| rest.split_once('}')) {
        Some((namespace, local)) => QName::new(Some(namespace), local),
        None => QName::new(None, text),
    }
}

/// Reads the text of a DTD as the external subset of a document the first time it is asked for one, and what `files` has after that (the
/// parameter entities the DTD refers to).
struct OwnDtd<'a> {
    text: Option<String>,
    location: String,
    files: &'a mut dyn SubsetLoader,
}

impl SubsetLoader for OwnDtd<'_> {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        match self.text.take() {
            Some(text) => Ok(Loaded { text, location: self.location.clone() }),
            None => self.files.load(request),
        }
    }
}

/// Whether `text` is a document that is checked against a grammar rather than a grammar: after its declaration, comments and
/// processing instructions comes a DOCTYPE or an element, and the element is not `schema` of XML Schema. (A DTD starts with a
/// declaration, a conditional section or a parameter entity reference.)
pub fn is_instance(text: &str) -> bool {
    let mut rest = text.trim_start_matches('\u{feff}');
    loop {
        rest = rest.trim_start();
        let skipped = if let Some(comment) = rest.strip_prefix("<!--") {
            comment.split_once("-->")
        } else if let Some(instruction) = rest.strip_prefix("<?") {
            instruction.split_once("?>")
        } else {
            break;
        };
        match skipped {
            Some((_, after)) => rest = after,
            None => return false,
        }
    }
    if rest.starts_with("<!DOCTYPE") {
        return true;
    }
    let element = rest.strip_prefix('<').and_then(|r| r.chars().next()).is_some_and(|c| c.is_alphabetic() || c == '_' || c == ':');
    if !element {
        return false;
    }
    let tree = dom::build(&parse(text).syntax());
    !tree.elements.first().is_some_and(|root| root.local == "schema" && root.namespace.as_deref() == Some(XSD_NAMESPACE))
}

/// The first few of `errors`, after `what` has them.
fn refused(what: &str, errors: &[String]) -> String {
    let shown: Vec<&str> = errors.iter().take(MAX_REPORTED).map(String::as_str).collect();
    format!("{what} has {} error(s), so no document is made from it: {}", errors.len(), shown.join(" "))
}

/// The root that was asked for. A name without a namespace also means the one element of that local name the schema declares in a
/// namespace; where there are several, or none, it stays as it is (and is then refused).
fn root_of(schema: &Schema, asked: QName) -> QName {
    let roots = schema_roots(schema);
    if asked.namespace.is_some() || roots.contains(&asked) {
        return asked;
    }
    let mut same = roots.into_iter().filter(|q| q.local == asked.local);
    match (same.next(), same.next()) {
        (Some(only), None) => only,
        _ => asked,
    }
}

fn from_schema(schema: &Schema, root: Option<QName>, options: &SampleOptions) -> Result<SampleDone, String> {
    let root = root.map(|asked| root_of(schema, asked));
    let made = sample_from_schema(schema, root.as_ref(), options).map_err(|e| e.to_string())?;
    let roots: Vec<String> = schema_roots(schema).iter().map(|q| q.to_string()).collect();
    Ok(SampleDone {
        kind: GrammarKind::Xsd,
        text: made.text,
        warnings: made.warnings,
        root: root.map(|q| q.to_string()).or_else(|| roots.first().cloned()),
        roots,
        grammar: None,
        schema_location: None,
    })
}

fn from_dtd(dtd: &Dtd, root: Option<&str>, options: &SampleOptions) -> Result<SampleDone, String> {
    let made = sample_from_dtd(dtd, root, options).map_err(|e| e.to_string())?;
    let roots = dtd_roots(dtd);
    Ok(SampleDone {
        kind: GrammarKind::Dtd,
        text: made.text,
        warnings: made.warnings,
        root: root.map(str::to_owned).or_else(|| roots.first().cloned()),
        roots,
        grammar: None,
        schema_location: None,
    })
}

/// A document made from the grammar the document `text`, at `location`, names, as validation finds it: the DTD of its DOCTYPE, else
/// the XML Schema of its root element's `xsi:schemaLocation` or `xsi:noNamespaceSchemaLocation`, else the one known for the
/// namespace of its root element. Unless `root` says otherwise the sample starts with the document's own root element.
/// The XML Schemas `text` names, as validation finds them: its own hints, else the ones that ship with the app for an electronic
/// invoice, else what the catalogs know for the namespace of its root element.
pub(crate) fn hints_of(text: &str, syntax: &SyntaxNode) -> Vec<SchemaHint> {
    let hints = schema_hints(syntax);
    if !hints.is_empty() {
        return hints;
    }
    if let Some(bundled) = crate::validation::implicit_schema(text) {
        return vec![SchemaHint { namespace: root_namespace(syntax), location: bundled }];
    }
    root_namespace(syntax).map(|namespace| crate::xsd_schemas::implicit_hints(&namespace)).unwrap_or_default()
}

fn sample_of_named(
    text: &str,
    location: &str,
    root: Option<&str>,
    options: &SampleOptions,
    resolver: &Resolver,
    subsets: &mut dyn SubsetLoader,
) -> Result<SampleDone, String> {
    let parsed = parse(text);
    let syntax = parsed.syntax();
    let doctype = doctype_parts(&syntax).filter(|p| p.system.is_some() || p.public.is_some() || p.subset.is_some());
    if let Some(parts) = doctype {
        let named = parts.system.clone().or_else(|| parts.public.clone()).unwrap_or_else(|| "the DTD of its DOCTYPE".to_owned());
        let Some((read, name)) = read_doctype(&syntax, text, location, subsets) else {
            return Err("the DTD the document names could not be read".to_owned());
        };
        let errors: Vec<String> =
            read.diagnostics.iter().filter(|d| d.diagnostic.severity() == Severity::Error).map(|d| d.diagnostic.message()).collect();
        if !errors.is_empty() {
            return Err(refused("the DTD", &errors));
        }
        if dtd_roots(&read.dtd).is_empty() {
            let why = read.diagnostics.first().map(|d| d.diagnostic.message()).unwrap_or_default();
            return Err(format!("{named} declares no element that could be read. {why}"));
        }
        let wanted = root.map(str::to_owned).or(name).filter(|n| root.is_some() || dtd_roots(&read.dtd).contains(n));
        let mut done = from_dtd(&read.dtd, wanted.as_deref(), options)?;
        done.grammar = Some(named);
        return Ok(done);
    }
    let tree = dom::build(&syntax);
    let own = tree.elements.first().map(|e| QName::new(e.namespace.as_deref(), &e.local));
    let hints = hints_of(text, &syntax);
    let nothing = "the document names no DTD and no XML Schema: assign one (Assign Schema), or make the sample from the schema itself";
    if hints.is_empty() {
        return Err(nothing.to_owned());
    }
    // (What the document writes for its own namespace, to be written in the sample.)
    let written = schema_hints(&syntax)
        .into_iter()
        .find(|h| own.as_ref().is_some_and(|o| o.namespace == h.namespace) && !h.location.is_empty())
        .map(|h| h.location);
    let named: Vec<&str> =
        hints.iter().map(|h| if h.location.is_empty() { h.namespace.as_deref().unwrap_or_default() } else { &h.location }).collect();
    let named = named.join(", ");
    crate::validation::install_schema_xpath();
    let mut loader = ResolvingLoader::new(resolver);
    let loaded = load_hinted(hints, location, &mut loader).map_err(|miss| miss.why)?;
    let errors: Vec<String> = loaded.problems.iter().filter(|d| d.diagnostic.severity() == Severity::Error).map(|d| d.diagnostic.message()).collect();
    if !errors.is_empty() {
        return Err(refused("the schema", &errors));
    }
    let schema = &loaded.assembly.schema;
    let asked = root.map(qname_of);
    let declared = own.clone().filter(|q| schema.element_by_name(q).is_some());
    let undeclared = asked.is_none() && declared.is_none();
    let mut done = from_schema(schema, asked.or(declared), options)?;
    if undeclared && let Some(own) = own {
        let first = done.root.clone().unwrap_or_default();
        done.warnings.insert(0, format!("The schema declares no element '{own}', so the sample starts with '{first}'."));
    }
    done.grammar = Some(named);
    done.schema_location = written;
    Ok(done)
}

/// A document made from the grammar `grammar` (the text of an XML Schema or of a DTD, which is at `location` when it is a file: what
/// relative references in it are taken from). With no `kind` said, `grammar` may also be a document that names its grammar with a
/// DOCTYPE or `xsi:schemaLocation`, and the sample is made from that one. `resolver` finds the schema documents it includes and
/// imports, `subsets` the files a DTD refers to. A grammar with errors is refused, naming the first few.
pub fn sample_document(
    grammar: &str,
    location: &str,
    kind: Option<GrammarKind>,
    root: Option<&str>,
    options: &SampleOptions,
    resolver: &Resolver,
    subsets: &mut dyn SubsetLoader,
) -> Result<SampleDone, String> {
    if kind.is_none() && is_instance(grammar) {
        return sample_of_named(grammar, location, root, options, resolver, subsets);
    }
    let kind = kind.unwrap_or_else(|| grammar_kind(grammar));
    match kind {
        GrammarKind::Xsd => {
            let mut loader = ResolvingLoader::new(resolver);
            let documents = load(grammar, location, &mut loader);
            crate::validation::install_schema_xpath();
            let assembly = assemble(&documents);
            let errors: Vec<String> = documents
                .diagnostics
                .iter()
                .chain(&assembly.diagnostics)
                .filter(|d| d.diagnostic.severity() == Severity::Error)
                .map(|d| d.diagnostic.message())
                .collect();
            if !errors.is_empty() {
                return Err(refused("the schema", &errors));
            }
            from_schema(&assembly.schema, root.map(qname_of), options)
        }
        GrammarKind::Dtd => {
            let mut loader = OwnDtd {
                text: Some(grammar.to_owned()),
                location: if location.is_empty() { "the DTD".to_owned() } else { location.to_owned() },
                files: subsets,
            };
            let probe = "<!DOCTYPE r SYSTEM \"dtd\"><r/>";
            let parsed = parse(probe);
            let Some((read, _)) = read_doctype(&parsed.syntax(), probe, location, &mut loader) else {
                return Err("the DTD could not be read".to_owned());
            };
            let errors: Vec<String> =
                read.diagnostics.iter().filter(|d| d.diagnostic.severity() == Severity::Error).map(|d| d.diagnostic.message()).collect();
            if !errors.is_empty() {
                return Err(refused("the DTD", &errors));
            }
            from_dtd(&read.dtd, root, options)
        }
    }
}

// --- the workers ---------------------------------------------------------------------------------------------------------------

/// One request for a schema.
pub struct SchemaJob {
    /// Says which request a result answers.
    pub serial: u64,
    pub documents: Vec<String>,
    pub options: InferOptions,
}

pub struct SchemaOutcome {
    pub serial: u64,
    pub result: Result<Generated, String>,
}

/// Generates schemas on a worker thread. `submit` returns at once; `poll` collects what has finished.
pub struct SchemaGenerator {
    worker: Worker<SchemaJob, SchemaOutcome>,
}

fn run_schema(job: SchemaJob) -> SchemaOutcome {
    let refs: Vec<&str> = job.documents.iter().map(String::as_str).collect();
    let result = match crate::guard(|| infer(&refs, &job.options)) {
        Ok(Ok(generated)) => Ok(generated),
        Ok(Err(e)) => Err(e.to_string()),
        Err(panic) => {
            log::error!("generating a schema failed: {panic}");
            Err("generating the schema failed (a bug); nothing was changed".to_owned())
        }
    };
    SchemaOutcome { serial: job.serial, result }
}

impl SchemaGenerator {
    pub fn new() -> Self {
        Self { worker: Worker::new("schema generation", run_schema) }
    }

    /// A generator with no thread: `submit` generates in the caller's thread (what the web does, and handy for tests).
    pub fn inline() -> Self {
        Self { worker: Worker::inline(run_schema) }
    }

    pub fn on_done(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.worker.on_done(notify);
    }

    pub fn submit(&self, job: SchemaJob) {
        self.worker.submit(0, job);
    }

    pub fn poll(&self) -> Vec<SchemaOutcome> {
        self.worker.poll().into_iter().map(|(_, outcome)| outcome).collect()
    }
}

impl Default for SchemaGenerator {
    fn default() -> Self {
        Self::new()
    }
}

/// One request for a sample document.
pub struct SampleJob {
    pub serial: u64,
    /// The text of the schema or the DTD, and where it is (empty when it has no file).
    pub grammar: String,
    pub location: String,
    /// The documents that are open, by their paths, so that a schema being edited is used as it is.
    pub open: Vec<(String, Buffer)>,
    pub kind: Option<GrammarKind>,
    pub root: Option<String>,
    pub options: SampleOptions,
}

pub struct SampleOutcome {
    pub serial: u64,
    pub result: Result<SampleDone, String>,
}

/// Generates sample documents on a worker thread.
pub struct SampleGenerator {
    worker: Worker<SampleJob, SampleOutcome>,
}

fn run_sample(resolvers: &ResolverFactory, job: SampleJob) -> SampleOutcome {
    let resolver = resolvers(Arc::new(OpenDocuments::new(job.open.clone())));
    let mut subsets = xmlcraft_dtd::ResolvingSubsetLoader::new(&resolver);
    let result =
        match crate::guard(|| sample_document(&job.grammar, &job.location, job.kind, job.root.as_deref(), &job.options, &resolver, &mut subsets)) {
            Ok(done) => done,
            Err(panic) => {
                log::error!("generating a sample failed: {panic}");
                Err("generating the sample failed (a bug); nothing was changed".to_owned())
            }
        };
    SampleOutcome { serial: job.serial, result }
}

impl SampleGenerator {
    /// A generator whose requests find the external parts of a DTD and schema documents with the resolvers `resolvers` makes (as
    /// [`crate::validation::Validator`] does).
    pub fn new(resolvers: ResolverFactory) -> Self {
        Self { worker: Worker::new("sample generation", move |job| run_sample(&resolvers, job)) }
    }

    pub fn inline(resolvers: ResolverFactory) -> Self {
        Self { worker: Worker::inline(move |job| run_sample(&resolvers, job)) }
    }

    pub fn on_done(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.worker.on_done(notify);
    }

    pub fn submit(&self, job: SampleJob) {
        self.worker.submit(0, job);
    }

    pub fn poll(&self) -> Vec<SampleOutcome> {
        self.worker.poll().into_iter().map(|(_, outcome)| outcome).collect()
    }
}

#[cfg(test)]
mod tests {
    use xmlcraft_dtd::NoLoader;
    use xmlcraft_infer::{Layout, Output};
    use xmlcraft_resolve::{Environment, FileAccess, FixedClock, Policy};

    use super::*;

    struct NoFiles;

    impl FileAccess for NoFiles {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            Err(format!("{path}: no such file"))
        }
    }

    fn resolvers() -> ResolverFactory {
        Arc::new(|buffers| {
            let env = Environment { buffers, files: Arc::new(NoFiles), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
            Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[])
        })
    }

    fn resolver() -> Resolver {
        resolvers()(Arc::new(OpenDocuments::new(Vec::new())))
    }

    const XSD: &str = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"a\"><xs:complexType><xs:sequence><xs:element name=\"b\" type=\"xs:int\"/></xs:sequence></xs:complexType></xs:element><xs:element name=\"z\" type=\"xs:string\"/></xs:schema>";
    const DTD: &str = "<!ELEMENT a (b)>\n<!ELEMENT b (#PCDATA)>\n";

    #[test]
    fn a_grammar_is_an_xml_schema_when_it_says_so_and_a_dtd_otherwise() {
        assert_eq!(grammar_kind(XSD), GrammarKind::Xsd);
        assert_eq!(grammar_kind(DTD), GrammarKind::Dtd);
        assert_eq!(grammar_kind("<schema/>"), GrammarKind::Dtd, "a schema element of no namespace is not one");
        assert_eq!(grammar_kind("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">"), GrammarKind::Dtd, "not well-formed");
        assert_eq!(grammar_kind(""), GrammarKind::Dtd);
    }

    #[test]
    fn a_sample_is_made_from_either_kind_and_names_its_roots() {
        let options = SampleOptions::default();
        let xsd = sample_document(XSD, "", None, None, &options, &resolver(), &mut NoLoader).expect("a sample");
        assert_eq!((xsd.kind, xsd.root.as_deref(), xsd.roots.clone()), (GrammarKind::Xsd, Some("a"), vec!["a".to_owned(), "z".to_owned()]));
        assert!(xsd.text.contains("<b>1</b>"), "{}", xsd.text);
        let z = sample_document(XSD, "", None, Some("z"), &options, &resolver(), &mut NoLoader).expect("a sample");
        assert_eq!(z.root.as_deref(), Some("z"));
        let dtd = sample_document(DTD, "", None, None, &options, &resolver(), &mut NoLoader).expect("a sample");
        assert_eq!((dtd.kind, dtd.root.as_deref(), dtd.roots), (GrammarKind::Dtd, Some("a"), vec!["a".to_owned(), "b".to_owned()]));
        // The kind can be told, which decides what the text is read as.
        assert!(sample_document(XSD, "", Some(GrammarKind::Dtd), None, &options, &resolver(), &mut NoLoader).is_err());
    }

    #[test]
    fn a_document_is_told_from_a_grammar() {
        for instance in ["<a/>", "\u{feff}<?xml version=\"1.0\"?>\n<!-- c --><?p?> <a>", "<!DOCTYPE a SYSTEM \"a.dtd\"><a/>", "<schema/>"] {
            assert!(is_instance(instance), "{instance}");
        }
        for grammar in [
            XSD,
            DTD,
            "",
            "<!ENTITY e \"<b>x</b>\">",
            "%p;",
            "<![INCLUDE[<!ELEMENT a ANY>]]>",
            "<?xml encoding=\"UTF-8\"?><!ELEMENT a ANY>",
            "<!-- <a/> -->",
            "<!-- open",
        ] {
            assert!(!is_instance(grammar), "{grammar}");
        }
    }

    #[test]
    fn a_root_may_be_asked_for_by_its_name_without_the_namespace() {
        let options = SampleOptions::default();
        let xsd = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"urn:t\"><xs:element name=\"a\"/><xs:element name=\"z\"/></xs:schema>";
        let z = sample_document(xsd, "", None, Some("z"), &options, &resolver(), &mut NoLoader).expect("a sample");
        assert_eq!(z.root.as_deref(), Some("{urn:t}z"));
        assert!(z.text.contains(":z"), "{}", z.text);
        let whole = sample_document(xsd, "", None, Some("{urn:t}z"), &options, &resolver(), &mut NoLoader).expect("a sample");
        assert_eq!(whole.text, z.text);
        let none = sample_document(xsd, "", None, Some("q"), &options, &resolver(), &mut NoLoader).map(|d| d.text);
        assert!(none.as_ref().is_err_and(|why| why.contains("'q' is not declared")), "{none:?}");
    }

    /// Resolvers that find only what is open.
    fn with_open(path: &str, text: &str) -> Resolver {
        resolvers()(Arc::new(OpenDocuments::new(vec![(path.to_owned(), Buffer::from_text(text))])))
    }

    #[test]
    fn a_sample_is_made_from_the_schema_a_document_names_and_starts_as_it_does() {
        let options = SampleOptions::default();
        let document = "<z xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"s.xsd\"/>";
        let resolver = with_open("/w/s.xsd", XSD);
        let done = sample_document(document, "/w/d.xml", None, None, &options, &resolver, &mut NoLoader).expect("a sample");
        assert_eq!((done.kind, done.root.as_deref(), done.grammar.as_deref()), (GrammarKind::Xsd, Some("z"), Some("s.xsd")));
        assert_eq!((done.schema_location.as_deref(), done.roots), (Some("s.xsd"), vec!["a".to_owned(), "z".to_owned()]));
        // Another root may be asked for, and one the schema does not declare gives way to the first, which is said.
        let other = sample_document(document, "/w/d.xml", None, Some("a"), &options, &resolver, &mut NoLoader).expect("a sample");
        assert_eq!(other.root.as_deref(), Some("a"));
        let unknown = document.replace("<z ", "<q ");
        let done = sample_document(&unknown, "/w/d.xml", None, None, &options, &resolver, &mut NoLoader).expect("a sample");
        assert!(done.warnings[0].contains("no element 'q'"), "{:?}", done.warnings);
        let err = sample_document("<z/>", "/w/d.xml", None, None, &options, &resolver, &mut NoLoader).expect_err("names none");
        assert!(err.contains("names no DTD and no XML Schema"), "{err}");
        let gone = document.replace("s.xsd", "gone.xsd");
        let err = sample_document(&gone, "/w/d.xml", None, None, &options, &resolver, &mut NoLoader).expect_err("not there");
        assert!(err.contains("gone.xsd"), "{err}");
    }

    #[test]
    fn a_sample_is_made_from_the_dtd_of_a_doctype() {
        let options = SampleOptions::default();
        let document = "<!DOCTYPE b [<!ELEMENT a (b)><!ELEMENT b (#PCDATA)>]><b/>";
        let done = sample_document(document, "", None, None, &options, &resolver(), &mut NoLoader).expect("a sample");
        assert_eq!((done.kind, done.root.as_deref(), done.schema_location), (GrammarKind::Dtd, Some("b"), None));
        let external = "<!DOCTYPE a SYSTEM \"d.dtd\"><a/>";
        let resolver = with_open("/w/d.dtd", DTD);
        let mut subsets = xmlcraft_dtd::ResolvingSubsetLoader::new(&resolver);
        let done = sample_document(external, "/w/d.xml", None, None, &options, &resolver, &mut subsets).expect("a sample");
        assert_eq!((done.root.as_deref(), done.grammar.as_deref()), (Some("a"), Some("d.dtd")));
        let err = sample_document(external, "/w/d.xml", None, None, &options, &resolver, &mut NoLoader).expect_err("not read");
        assert!(err.contains("d.dtd") || err.contains("DTD"), "{err}");
    }

    #[test]
    fn a_grammar_with_errors_is_refused_and_names_them() {
        let broken = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"a\" type=\"nothing\"/></xs:schema>";
        let err = sample_document(broken, "", None, None, &SampleOptions::default(), &resolver(), &mut NoLoader).expect_err("broken");
        assert!(err.contains("1 error") && err.contains("nothing"), "{err}");
        let err = sample_document("<!ELEMENT a (b", "", Some(GrammarKind::Dtd), None, &SampleOptions::default(), &resolver(), &mut NoLoader)
            .expect_err("broken");
        assert!(err.contains("error"), "{err}");
    }

    #[test]
    fn a_schema_generator_answers_the_request_it_was_given() {
        let generator = SchemaGenerator::inline();
        let options = InferOptions { output: Output::Xsd { layout: Layout::VenetianBlind }, ..InferOptions::default() };
        generator.submit(SchemaJob { serial: 7, documents: vec!["<a><b/></a>".to_owned()], options });
        let got = generator.poll();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].serial, 7);
        let files = &got[0].result.as_ref().expect("generated").files;
        assert!(files[0].text.contains("aType"), "{}", files[0].text);
        generator.submit(SchemaJob { serial: 8, documents: vec!["<a>".to_owned()], options: InferOptions::default() });
        let got = generator.poll();
        assert_eq!(got[0].serial, 8);
        assert!(got[0].result.as_ref().expect_err("not well-formed").contains("Document 1 is not well-formed"));
    }

    #[test]
    fn a_sample_generator_uses_an_open_schema_and_says_which_request_it_answers() {
        let generator = SampleGenerator::inline(resolvers());
        let main = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:include schemaLocation=\"part.xsd\"/><xs:element name=\"r\" type=\"t\"/></xs:schema>";
        let part = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:simpleType name=\"t\"><xs:restriction base=\"xs:string\"><xs:enumeration value=\"from the open part\"/></xs:restriction></xs:simpleType></xs:schema>";
        let job = |serial: u64, open: Vec<(String, Buffer)>| SampleJob {
            serial,
            grammar: main.to_owned(),
            location: "/work/main.xsd".to_owned(),
            open,
            kind: None,
            root: None,
            options: SampleOptions::default(),
        };
        generator.submit(job(3, vec![("/work/part.xsd".to_owned(), Buffer::from_text(part))]));
        let got = generator.poll();
        assert_eq!(got[0].serial, 3);
        assert!(got[0].result.as_ref().expect("made").text.contains("from the open part"));
        // Without the part open, it is not found, which the answer says.
        generator.submit(job(4, Vec::new()));
        let got = generator.poll();
        assert_eq!(got[0].serial, 4);
        assert!(got[0].result.as_ref().expect_err("part missing").contains("error"));
    }
}
