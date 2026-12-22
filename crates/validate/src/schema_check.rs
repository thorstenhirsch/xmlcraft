//! The whole check of a document against a schema: the syntax, the schema the document names (or the one it is told to use), found
//! through a [`SchemaLoader`], assembled, and the document validated against it.

use xmlcraft_syntax::{Diagnostic, Severity, SyntaxNode};
use xmlcraft_xsd::{
    Assembly, Documents, LoadKind, LoadRequest, Loaded, SchemaLoader, SourcedDiagnostic, XSD_NAMESPACE, XsdVersion, assemble, load_with,
};

use crate::declaration::Declaration;
use crate::xsd_document::{SchemaHint, schema_hints, validate_against_schema_linked};

/// What came of checking a document against a schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchemaOutcome {
    /// The document was validated (the schema may have had problems of its own).
    Validated,
    /// The document is not well-formed, so it was not validated.
    NotWellFormed,
    /// There was no schema to validate against, and why.
    NoSchema(String),
}

/// What is wrong with a document and the schema it was checked against.
#[derive(Clone, Debug)]
pub struct SchemaCheck {
    pub outcome: SchemaOutcome,
    /// The problems of the document's syntax, as the parser found them.
    pub well_formedness: Vec<Diagnostic>,
    /// The validity problems of the document, in order of position.
    pub validity: Vec<Diagnostic>,
    /// For each of `validity`, where the rule it is about is declared (`document` indexes [`SchemaCheck::sources`]); none where that is
    /// not known.
    pub declarations: Vec<Option<Declaration>>,
    /// The problems of the schema; `source` indexes [`SchemaCheck::sources`].
    pub schema_problems: Vec<SourcedDiagnostic>,
    /// The locations of the schema documents that were read.
    pub sources: Vec<String>,
    /// The schemas the document was checked against, as asked for.
    pub schemas: Vec<SchemaHint>,
    /// The version of XML Schema the schema was read by (none when there was no schema).
    pub xsd_version: Option<XsdVersion>,
}

impl SchemaCheck {
    fn without_schema(syntax: &[Diagnostic], outcome: SchemaOutcome, schemas: Vec<SchemaHint>) -> Self {
        Self {
            outcome,
            well_formedness: syntax.to_vec(),
            validity: Vec::new(),
            declarations: Vec::new(),
            schema_problems: Vec::new(),
            sources: Vec::new(),
            schemas,
            xsd_version: None,
        }
    }

    pub fn schema_errors(&self) -> usize {
        self.schema_problems.iter().filter(|p| p.diagnostic.severity() == Severity::Error).count()
    }
}

/// The schema a document names (or is told to use), loaded and assembled.
#[derive(Debug)]
pub struct LoadedSchema {
    pub assembly: Assembly,
    /// The problems of the schema documents (reading, loading and assembling); `source` indexes [`LoadedSchema::sources`].
    pub problems: Vec<SourcedDiagnostic>,
    /// The locations of the schema documents that were read.
    pub sources: Vec<String>,
    /// The schemas that were asked for.
    pub hints: Vec<SchemaHint>,
}

/// Why there is no schema to check or complete against, and which were asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoSchema {
    pub why: String,
    pub hints: Vec<SchemaHint>,
}

/// Find, load and assemble the schema a parsed document names with `xsi:schemaLocation` and `xsi:noNamespaceSchemaLocation`, or `explicit`
/// (a location relative to `location`, the place the document is) instead of them. `loader` finds the schema documents.
pub fn load_schema(root: &SyntaxNode, location: &str, explicit: Option<&str>, loader: &mut dyn SchemaLoader) -> Result<LoadedSchema, NoSchema> {
    load_schema_with(root, location, explicit, loader, None)
}

/// [`load_schema`] by the version `version` of XML Schema (`None`: the version the schema asks for, see [`xmlcraft_xsd::load`]).
pub fn load_schema_with(
    root: &SyntaxNode,
    location: &str,
    explicit: Option<&str>,
    loader: &mut dyn SchemaLoader,
    version: Option<XsdVersion>,
) -> Result<LoadedSchema, NoSchema> {
    let hints = match explicit {
        Some(location) => vec![SchemaHint { namespace: None, location: location.to_owned() }],
        None => schema_hints(root),
    };
    load_hinted_with(hints, location, loader, version)
}

/// Load and assemble the schemas `hints` ask for (as a document at `location` names them). One is the root of the load; several are
/// imported by a schema of no namespace that is made here; none is `NoSchema`.
pub fn load_hinted(hints: Vec<SchemaHint>, location: &str, loader: &mut dyn SchemaLoader) -> Result<LoadedSchema, NoSchema> {
    load_hinted_with(hints, location, loader, None)
}

/// [`load_hinted`] by the version `version` of XML Schema (`None`: the version the schema asks for). Several schemas are imported by
/// one that is made here, which asks for no version: with `None` they are read as 1.1 when one of them asks for it.
pub fn load_hinted_with(
    hints: Vec<SchemaHint>,
    location: &str,
    loader: &mut dyn SchemaLoader,
    version: Option<XsdVersion>,
) -> Result<LoadedSchema, NoSchema> {
    let documents = hinted_documents(&hints, location, loader, version).map_err(|why| NoSchema { why, hints: hints.clone() })?;
    let mut assembly = assemble(&documents);
    let mut problems: Vec<SourcedDiagnostic> = documents.diagnostics.clone();
    problems.append(&mut assembly.diagnostics);
    let sources = documents.list.iter().map(|d| d.location.clone()).collect();
    Ok(LoadedSchema { assembly, problems, sources, hints })
}

/// The schema documents `hints` ask for, loaded and not assembled (for what shows a schema as it is written). The error says why
/// there are none.
pub fn hinted_documents(
    hints: &[SchemaHint],
    location: &str,
    loader: &mut dyn SchemaLoader,
    version: Option<XsdVersion>,
) -> Result<Documents, String> {
    match hints {
        [] => Err("the document names no schema (xsi:schemaLocation or xsi:noNamespaceSchemaLocation) and none was given".to_owned()),
        // One schema is the root of the load.
        [only] => {
            let request =
                LoadRequest { kind: LoadKind::Include, namespace: only.namespace.as_deref(), location: Some(&only.location), base: location };
            match loader.load(&request) {
                Ok(loaded) => Ok(load_with(&loaded.text, &loaded.location, loader, version)),
                Err(why) => {
                    // (A hint with no location is a namespace to be looked up.)
                    let name = if only.location.is_empty() { only.namespace.as_deref().unwrap_or_default() } else { only.location.as_str() };
                    Err(format!("the schema '{name}' could not be loaded: {why}"))
                }
            }
        }
        // Several are imported by a schema of no namespace that is made here.
        many => {
            let imports: String = many
                .iter()
                .map(|h| match &h.namespace {
                    Some(ns) => format!("<xs:import namespace=\"{}\" schemaLocation=\"{}\"/>", escape(ns), escape(&h.location)),
                    None => format!("<xs:include schemaLocation=\"{}\"/>", escape(&h.location)),
                })
                .collect();
            let wrapper = format!("<xs:schema xmlns:xs=\"{XSD_NAMESPACE}\">{imports}</xs:schema>");
            // The wrapper asks for nothing; a schema it imports may ask for 1.1, and then all of them are read again as 1.1. The second
            // reading gets what the first one fetched from the first one, so it costs the loader (and its budget) nothing twice.
            let mut replay = Replay { inner: loader, seen: Vec::new() };
            let first = load_with(&wrapper, location, &mut replay, version);
            let asks_for_1_1 = version.is_none() && first.list.iter().skip(1).any(|d| d.asks_for == XsdVersion::V1_1);
            Ok(if asks_for_1_1 { load_with(&wrapper, location, &mut replay, Some(XsdVersion::V1_1)) } else { first })
        }
    }
}

/// A loader that remembers what it was asked and what it answered, so that a second reading of the same schema asks the loader
/// underneath only for what the first did not. (The answers are as many as the loader underneath gave, which its own limits bound.)
struct Replay<'a> {
    inner: &'a mut dyn SchemaLoader,
    seen: Vec<(Asked, Result<Loaded, String>)>,
}

/// A request, owned: what it asks for and from where.
#[derive(PartialEq, Eq)]
struct Asked {
    kind: LoadKind,
    namespace: Option<String>,
    location: Option<String>,
    base: String,
}

impl SchemaLoader for Replay<'_> {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        let asked = Asked {
            kind: request.kind,
            namespace: request.namespace.map(str::to_owned),
            location: request.location.map(str::to_owned),
            base: request.base.to_owned(),
        };
        if let Some((_, answer)) = self.seen.iter().find(|(a, _)| *a == asked) {
            return answer.clone();
        }
        let answer = self.inner.load(request);
        self.seen.push((asked, answer.clone()));
        answer
    }

    fn identity(&self, location: &str) -> String {
        self.inner.identity(location)
    }
}

/// Check a parsed document against a schema. `explicit` is the location of the schema to use (relative to `location`, the place the
/// document is); without it, the schemas the document names itself are used. `loader` finds the schema documents.
pub fn check_against_schema(
    root: &SyntaxNode,
    syntax: &[Diagnostic],
    location: &str,
    explicit: Option<&str>,
    loader: &mut dyn SchemaLoader,
) -> SchemaCheck {
    check_against_schema_with(root, syntax, location, explicit, loader, None)
}

/// [`check_against_schema`] by the version `version` of XML Schema (`None`: the version the schema asks for, which is 1.0 unless its
/// `vc:minVersion` is above 1.0).
pub fn check_against_schema_with(
    root: &SyntaxNode,
    syntax: &[Diagnostic],
    location: &str,
    explicit: Option<&str>,
    loader: &mut dyn SchemaLoader,
    version: Option<XsdVersion>,
) -> SchemaCheck {
    if syntax.iter().any(|d| d.severity() == Severity::Error) {
        return SchemaCheck::without_schema(syntax, SchemaOutcome::NotWellFormed, Vec::new());
    }
    let loaded = match load_schema_with(root, location, explicit, loader, version) {
        Ok(loaded) => loaded,
        Err(NoSchema { why, hints }) => return SchemaCheck::without_schema(syntax, SchemaOutcome::NoSchema(why), hints),
    };
    let (validity, declarations) = validate_against_schema_linked(root, &loaded.assembly.schema);
    SchemaCheck {
        outcome: SchemaOutcome::Validated,
        well_formedness: syntax.to_vec(),
        validity,
        declarations,
        schema_problems: loaded.problems,
        sources: loaded.sources,
        schemas: loaded.hints,
        xsd_version: Some(loaded.assembly.schema.version),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}
