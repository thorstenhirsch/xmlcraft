//! `about`: what the About window shows, for a script or an agent: the version, the licence, who contributed, and what XmlCraft carries
//! from others under which licence.

use serde_json::{Value, json};
use xmlcraft_engine::about::{CONTRIBUTORS_JSON, LICENSE, NOTICE, REPOSITORY, SchemaSet, credits_from, schema_sets, shown_name};

use crate::documents::json_result;
use crate::files_find::flag;
use crate::tools::ToolDef;
use crate::{Automation, Content, Result};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![ToolDef {
        name: "about",
        title: "About XmlCraft",
        description: "XmlCraft's version, licence and source, who contributed to it, and the third-party material and bundled schemas \
                      it carries, each with its licence.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "files": { "type": "boolean", "description": "List every bundled schema file (default: only how many each set has)" },
                "real_names": { "type": "boolean", "description": "Use the real names that contributors gave (default false)" },
            },
            "additionalProperties": false,
        }),
        read_only: true,
        destructive: false,
        handler: about,
    }]
}

fn about(_: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let files = flag(args, "files", false)?;
    let real_names = flag(args, "real_names", false)?;
    let credits = credits_from(CONTRIBUTORS_JSON);
    let contributors: Vec<Value> = credits
        .contributors
        .iter()
        .map(|c| {
            json!({
                "name": shown_name(c, real_names),
                "login": c.login,
                "pull_requests": c.prs,
                "commits": c.commits,
                "lines_added": c.lines_added,
                "lines_deleted": c.lines_deleted,
            })
        })
        .collect();
    let models: Vec<Value> = credits.models.iter().map(|m| json!({ "name": m.name, "commits": m.commits })).collect();
    let schemas: Vec<Value> = schema_sets().iter().map(|set| schema_set(set, files)).collect();
    json_result(json!({
        "name": "XmlCraft",
        "version": env!("CARGO_PKG_VERSION"),
        "license": LICENSE,
        "repository": REPOSITORY,
        "contributors": contributors,
        "models": models,
        "schemas": schemas,
        "notice": NOTICE,
    }))
}

fn schema_set(set: &SchemaSet, files: bool) -> Value {
    let mut out = json!({
        "name": set.name,
        "title": set.title,
        "author": set.author,
        "licence": set.licence,
        "licence_file": set.licence_file,
        "licences": xmlcraft_engine::about::set_licences(set)
            .iter()
            .map(|l| json!({ "licence": l.licence, "licence_file": l.licence_file }))
            .collect::<Vec<_>>(),
        "files": set.files.len(),
    });
    if files {
        out["file_list"] = set
            .files
            .iter()
            .map(|f| {
                let licence = f.own_licence.map_or(set.licence, |own| own.licence);
                json!({ "path": f.path, "title": f.title, "url": f.url, "licence": licence })
            })
            .collect();
    }
    out
}
