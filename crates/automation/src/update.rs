//! `update_check`: whether a newer XmlCraft has been released, asked of GitHub with the session's network client. Calling the tool is
//! the act that starts the request (AGENTS.md §4); nothing is downloaded or installed.

use serde_json::{Value, json};
use xmlcraft_engine::update::{RELEASES_PAGE, check};

use crate::documents::{fail, json_result};
use crate::tools::ToolDef;
use crate::{Automation, Content, Result, ToolError};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![ToolDef {
        name: "update_check",
        title: "Check for a newer XmlCraft",
        description: "Ask the project's releases on GitHub whether there is a newer XmlCraft than this one: `current`, `latest`, `newer` and the `page` to get it from. Nothing is sent but \
                      the request, and nothing is downloaded or installed (refused when the session has no network client).",
        input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        read_only: true,
        destructive: false,
        handler: update_check,
    }]
}

fn update_check(a: &mut Automation, _: &Value) -> Result<Vec<Content>> {
    let Some(client) = a.network().client() else {
        return fail("this session has no network client, so GitHub is not asked (the program gives a real session one)");
    };
    let current = env!("CARGO_PKG_VERSION");
    let update = check(client.as_ref(), current).map_err(ToolError::Failed)?;
    json_result(json!({ "current": current, "latest": update.latest, "newer": update.newer, "page": RELEASES_PAGE }))
}
