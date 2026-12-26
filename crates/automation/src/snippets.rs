//! `snippet_list` and `snippet_insert`: what Insert Snippet offers for a document, and putting one in.
//!
//! The user's own snippets are read from the file named by `own` (through the root confinement); nothing is written.

use serde_json::{Value, json};
use xmlcraft_editor::parse_snippet;
use xmlcraft_engine::doc_kind::{DocKind, doc_kind};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::snippets::{MAX_FILE_BYTES, OwnSnippet, Scope, read_own, scope_of, snippets_for};

use crate::documents::{
    Source, analysis_of, carets_json, describe, fail, id_arg, index_of, json_result, language_source_properties, place_caret, source, text_arg,
};
use crate::tools::ToolDef;
use crate::{Automation, Content, Result, ToolError};

pub(crate) fn tools() -> Vec<ToolDef> {
    let mut listed = language_source_properties();
    if let Some(map) = listed.as_object_mut() {
        map.insert("own".into(), json!({ "type": "string", "description": "The user's snippet file (snippets.jsonc), to list its snippets too" }));
    }
    let inserted = json!({
        "id": { "type": "integer", "minimum": 0, "description": "The open document" },
        "title": { "type": "string", "description": "The snippet, by the title snippet_list gives" },
        "own": { "type": "string", "description": "The user's snippet file, when the snippet is one of its own" },
        "line": { "type": "integer", "minimum": 1, "description": "Where to put it (with `column`); else at the caret or the selection" },
        "column": { "type": "integer", "minimum": 1 },
    });
    vec![
        ToolDef {
            name: "snippet_list",
            title: "The snippets for a document",
            description: "The snippets Insert Snippet offers for an open document (`id`), a file (`path`) or `text` (with `language`): the user's own (from \
                          the file `own`) first, then the built-in ones for that kind of document. Returns `scope` (xml, xsd, xslt, schematron, dtd, json, \
                          yaml, html, xquery or rnc), `snippets` (`title`, `body`, `own`) and `problems` of the snippet file. In a body `$1` and `${1:what}` \
                          are stops Tab moves between, `$0` is where the caret ends and `${selection}` the selected text.",
            input_schema: json!({ "type": "object", "properties": listed, "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: snippet_list,
        },
        ToolDef {
            name: "snippet_insert",
            title: "Insert a snippet into a document",
            description: "Put the snippet `title` into an open document (`id`) at the caret or in place of the selection (doc_select), indented as the \
                          line it starts on, and select its first stop: type with doc_type, move to the next stop with doc_key Tab. Returns `carets`, \
                          `in_snippet` (Tab still moves between stops) and `document`.",
            input_schema: json!({ "type": "object", "properties": inserted, "required": ["id", "title"], "additionalProperties": false }),
            read_only: false,
            destructive: false,
            handler: snippet_insert,
        },
    ]
}

/// The user's snippets in the file `own`, if one is named, and what is wrong with it.
fn own_snippets(a: &Automation, args: &Value) -> Result<(Vec<OwnSnippet>, Vec<String>)> {
    let Some(path) = args.get("own") else { return Ok((Vec::new(), Vec::new())) };
    let file = source(a, &json!({ "path": path }))?;
    if file.text.len() > MAX_FILE_BYTES {
        return Err(ToolError::Failed("the snippet file is larger than 1 MB".to_owned()));
    }
    Ok(read_own(&file.text))
}

/// What the text is, as far as snippets go.
fn scope(a: &Automation, source: &Source) -> Scope {
    let name = match (&source.path, source.id) {
        (Some(path), _) => path.to_string_lossy().into_owned(),
        (None, Some(id)) => index_of(a, id).ok().and_then(|i| a.session.document(i)).map(|d| d.name().to_owned()).unwrap_or_default(),
        (None, None) => String::new(),
    };
    let kind = match source.language {
        Language::Xml => doc_kind(&name, analysis_of(source).ok().as_ref()),
        Language::Json(_) | Language::Bson => DocKind::Json,
        Language::Yaml => DocKind::Yaml,
        Language::Html => DocKind::Html,
        Language::XQuery => DocKind::XQuery,
        Language::Dtd => DocKind::Dtd,
        Language::RelaxNgCompact => DocKind::RelaxNgCompact,
    };
    scope_of(kind, &source.text)
}

fn snippet_list(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (own, problems) = own_snippets(a, args)?;
    let document = source(a, args)?;
    let scope = scope(a, &document);
    let snippets: Vec<Value> =
        snippets_for(scope, &document.text, &own).into_iter().map(|s| json!({ "title": s.title, "body": s.body, "own": s.own })).collect();
    json_result(json!({ "scope": scope.name(), "snippets": snippets, "problems": problems }))
}

fn snippet_insert(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (own, problems) = own_snippets(a, args)?;
    let id = id_arg(args)?;
    let document = source(a, &json!({ "id": id }))?;
    let title = text_arg(args, "title").unwrap_or_default();
    let found = snippets_for(scope(a, &document), &document.text, &own).into_iter().find(|s| s.title == title);
    let Some(snippet) = found else {
        return fail(format!("there is no snippet {title:?} for this document (snippet_list has them)"));
    };
    let index = index_of(a, id)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    place_caret(doc, args)?;
    if !doc.editor_mut().insert_snippet(&parse_snippet(&snippet.body)) {
        return fail("the snippet is too large to insert".to_owned());
    }
    json_result(json!({ "carets": carets_json(doc), "in_snippet": doc.editor().in_snippet(), "document": describe(doc), "problems": problems }))
}
