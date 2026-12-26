//! `xml_hover`: what the window's hover tip says about the element or attribute at a place, from the DTD of the document or else
//! the XML Schema it names. Both are read as validation reads them: files through the root confinement, nothing downloaded.

use serde_json::{Value, json};
use xmlcraft_dtd::doctype_parts;
use xmlcraft_engine::hover::{Hover, from_dtd, from_schema, tag_at};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::schema_info::info_at;
use xmlcraft_syntax::parse;
use xmlcraft_text::Buffer;

use crate::documents::{fail, json_result, language_source_and_position_properties, position_arg, source};
use crate::tools::ToolDef;
use crate::validate::schema_resolver;
use crate::{Automation, Content, Result};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![ToolDef {
        name: "xml_hover",
        title: "What is under the pointer",
        description: "On an entity reference (`&name;`): what the DTD declares for it, and `definition`, where Go to Definition leads (the file of an external entity, else the declaration). Otherwise: What the DTD (or, with no DOCTYPE, the XML Schema a document names) declares for the element or attribute whose name or \
                      value is at `line` and `column` (from 1) or a byte `offset` of an XML document (`id`, `path` or `text`): `title` (the name \
                      and its type), `facts` (occurrences, content, default or fixed value, attributes), `values`, the schema's `documentation`, \
                      and `text`, the whole tip as lines. For a DTD file (`.dtd`, `.mod`, `.ent`): the declarations of the name at the place and the \
                      comment before them. `found` is false, with a `reason`, anywhere else or where nothing is declared.",
        input_schema: json!({ "type": "object", "properties": language_source_and_position_properties(), "additionalProperties": false }),
        read_only: true,
        destructive: false,
        handler: xml_hover,
    }]
}

fn xml_hover(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let document = source(a, args)?;
    if document.text.len() > xmlcraft_engine::analysis::MAX_ANALYSED_BYTES {
        return fail("the text is too large to analyse");
    }
    if document.language == Language::Dtd {
        let buffer = Buffer::from_text(&document.text);
        let offset = position_arg(&document.text, &buffer, args)?;
        let location = document.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        return match xmlcraft_engine::dtd_refs::describe(&document.text, &location, offset, &schema_resolver(a)) {
            Some(tip) => json_result(json!({
                "found": true, "title": tip.title, "facts": tip.facts, "documentation": tip.documentation, "text": tip.text(),
            })),
            None => json_result(json!({ "found": false, "reason": "the place is not on a name of the DTD" })),
        };
    }
    if !document.language.is_xml() {
        return fail("the tip is of XML documents and DTD files");
    }
    let buffer = Buffer::from_text(&document.text);
    let offset = position_arg(&document.text, &buffer, args)?;
    let nothing = |why: &str| json_result(json!({ "found": false, "reason": why }));
    // On `&name;` it is the entity that is told, with where Go to Definition leads.
    if xmlcraft_engine::entity_ref::reference_at(&document.text, offset).is_some() {
        let location = document.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(found) = xmlcraft_engine::entity_ref::entity_at(&document.text, &location, offset, &schema_resolver(a), true) else {
            return nothing("the entity is not declared in what was read of the DTD");
        };
        let (tip, at) = (found.hover, found.definition);
        return json_result(json!({
            "found": true, "title": tip.title, "facts": tip.facts, "documentation": tip.documentation, "text": tip.text(),
            "definition": { "location": at.location, "line": at.line + 1, "column": at.column + 1 },
        }));
    }
    let Some(place) = tag_at(&document.text, offset) else { return nothing("the place is not in a tag") };
    let root = parse(&document.text).syntax();
    let tip: Option<Hover> = if let Some(parts) = doctype_parts(&root) {
        let location = document.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(doctype) = document.text.get(parts.range.clone()) else { return nothing("the DOCTYPE is not text") };
        let resolver = schema_resolver(a);
        let mut loader = xmlcraft_dtd::ResolvingSubsetLoader::new(&resolver);
        let Some(grammar) = xmlcraft_engine::schema::read(doctype, parts.range.start, &location, &mut loader) else {
            return nothing("the DOCTYPE is too large to be read");
        };
        from_dtd(&grammar, place)
    } else {
        let (_, model) = match crate::schema_view::model(a, args) {
            Ok(loaded) => loaded,
            Err(_) => return nothing("the document has no DOCTYPE and no schema is known for it"),
        };
        info_at(&model, &document.text, offset, model.own.then_some(0)).ok().map(|found| from_schema(&found.info))
    };
    let Some(tip) = tip else { return nothing("nothing of this name is declared here") };
    json_result(json!({
        "found": true,
        "element": place.element,
        "attribute": place.attribute,
        "title": tip.title,
        "facts": tip.facts,
        "values": tip.values,
        "more_values": tip.more_values,
        "documentation": tip.documentation,
        "text": tip.text(),
    }))
}
