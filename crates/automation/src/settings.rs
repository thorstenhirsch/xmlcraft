//! The preferences of the editor: what new documents are written with and what typing does. The window keeps them between runs; here
//! they last as long as the session.

use serde_json::{Value, json};
use xmlcraft_text::eol::Eol;

use crate::documents::{json_result, text_arg};
use crate::tools::ToolDef;
use crate::{Automation, Content, Result};

pub(crate) fn tools() -> Vec<ToolDef> {
    let width = json!({ "type": "integer", "minimum": 1, "maximum": xmlcraft_engine::editor_preferences::MAX_WIDTH });
    vec![ToolDef {
        name: "app_settings",
        title: "Read or change the editor's preferences",
        description: "What new documents are written with and what typing does. Give the ones to change; with none, they are only reported. A file's \
                      own line endings and indentation win over these. Line ending and indentation apply to documents opened or made from then on; \
                      tab width, pairing and end tags to open ones too. They last as long as this session.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "tab_width": width.clone(),
                "indent_size": width,
                "indent_style": { "type": "string", "enum": ["spaces", "tabs"] },
                "new_line_ending": { "type": "string", "enum": ["lf", "crlf", "cr"] },
                "auto_pair": { "type": "boolean", "description": "Typing a quote or a bracket writes the pair" },
                "auto_close": { "type": "boolean", "description": "Typing > that ends a start tag writes the end tag" },
            },
            "required": [],
            "additionalProperties": false,
        }),
        read_only: false,
        destructive: false,
        handler: app_settings,
    }]
}

fn app_settings(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let mut preferences = a.session.editor_preferences().clone();
    // (The schema of the tool has checked the types and the ranges.)
    let number = |key: &str| args.get(key).and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok());
    let switch = |key: &str| args.get(key).and_then(Value::as_bool);
    preferences.tab_width = number("tab_width").unwrap_or(preferences.tab_width);
    preferences.indent_size = number("indent_size").unwrap_or(preferences.indent_size);
    if let Some(style) = text_arg(args, "indent_style") {
        preferences.use_tabs = style == "tabs";
    }
    preferences.new_line_ending = match text_arg(args, "new_line_ending") {
        Some("lf") => Eol::Lf,
        Some("crlf") => Eol::CrLf,
        Some("cr") => Eol::Cr,
        _ => preferences.new_line_ending,
    };
    preferences.auto_pair = switch("auto_pair").unwrap_or(preferences.auto_pair);
    preferences.auto_close = switch("auto_close").unwrap_or(preferences.auto_close);
    a.session.set_editor_preferences(preferences);
    let p = a.session.editor_preferences();
    json_result(json!({
        "tab_width": p.tab_width,
        "indent_size": p.indent_size,
        "indent_style": if p.use_tabs { "tabs" } else { "spaces" },
        "new_line_ending": p.new_line_ending.label().to_ascii_lowercase(),
        "auto_pair": p.auto_pair,
        "auto_close": p.auto_close,
    }))
}
