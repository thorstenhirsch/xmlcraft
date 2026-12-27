//! The document and XML tools: open and edit documents, check them, outline them and format them.
//!
//! Positions are `line` and `column`, both counted from 1, the column in characters. Paths go through the root confinement. A tool
//! that writes a file never replaces one that changed on disk since it was read, or one whose bytes were not valid, without being told
//! to (`force`, or a different path).

use std::path::PathBuf;

use serde_json::{Value, json};
use xmlcraft_editor::find::{MAX_MATCHES, Matcher, Query};
use xmlcraft_editor::whitespace::{Blank, Indentation, guide_step, indent_columns, line_end};
use xmlcraft_engine::analysis::{Analysis, Skipped, analyze, analyze_as, analyze_guarded_as};
use xmlcraft_engine::folding::{FoldAction, FoldRange};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::node_path::node_path;
use xmlcraft_engine::quickfix::QuickFix;
use xmlcraft_engine::validity_fix::ValidityFixer;
use xmlcraft_engine::{Document, SaveError};
use xmlcraft_format::sort::KeyOrder;
use xmlcraft_format::{BlankLines, FormatError, Indent, IndentSequences};
use xmlcraft_syntax::{Diagnostic, Severity};
use xmlcraft_text::encoding::{Encoding, decode, sniff};
use xmlcraft_text::eol::Eol;
use xmlcraft_text::{Buffer, Edit, Position};

use crate::tools::ToolDef;
use crate::{Automation, Content, Result, ToolError};

/// The most text one call returns.
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
/// The most problems one call lists (the counts are always complete).
const MAX_PROBLEMS: usize = 500;
/// The most outline items one call lists.
const MAX_OUTLINE: usize = 5_000;

pub(crate) fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(ToolError::Failed(message.into()))
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

/// The properties that say where the XML is: an open document, a file, or text.
pub(crate) fn source_properties() -> Value {
    json!({
        "id": { "type": "integer", "minimum": 0, "description": "An open document (from doc_open, doc_new or doc_list)" },
        "path": { "type": "string", "description": "A file to read (it is not opened as a document)" },
        "text": { "type": "string", "description": "The text itself (XML; for the tools that read other languages, see `language`)" },
    })
}

/// [`source_properties`] with `language`, for the tools that read any of the supported languages, not only XML.
pub(crate) fn language_source_properties() -> Value {
    let mut properties = source_properties();
    add_language(&mut properties);
    properties
}

fn add_language(properties: &mut Value) {
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "language".into(),
            json!({ "type": "string", "enum": ["xml", "json", "jsonc", "json5", "jsonl", "yaml", "bson", "html", "dtd", "rnc"], "description": "What `text` is written in (default xml). An open document or a file is read by its name: JSON for `.json` (also `.geojson`, `.webmanifest`, `.har`, `.ipynb`, `.jsonld`, `.map`), JSON with comments for `.jsonc` and editor configuration files such as `tsconfig.json` and `settings.json`, `.json5`, JSON Lines for `.jsonl` and `.ndjson`, YAML for `.yaml` and `.yml`, a BSON file (`.bson`) as the Extended JSON text of its documents (for `text`, `bson` means that text), an Avro object container file (`.avro`) as JSON Lines (the schema, then a record to a line); `.html` and `.htm` for HTML5; a DTD (read as an external subset, not as a document) for `.dtd`, `.mod` and `.ent`; a RELAX NG schema in the compact syntax for `.rnc`; anything else is XML." }),
        );
    }
}

/// The properties that say which text, and a place in it: `line` and `column` (from 1) or a byte `offset`.
pub(crate) fn source_and_position_properties() -> Value {
    let mut properties = source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert("line".into(), json!({ "type": "integer", "minimum": 1 }));
        map.insert("column".into(), json!({ "type": "integer", "minimum": 1 }));
        map.insert(
            "offset".into(),
            json!({ "type": "integer", "minimum": 0, "description": "A byte offset of the text, instead of line and column" }),
        );
    }
    properties
}

/// [`source_and_position_properties`], for a tool that reads more than XML.
pub(crate) fn language_source_and_position_properties() -> Value {
    let mut properties = source_and_position_properties();
    add_language(&mut properties);
    properties
}

/// The properties that say what to search for.
fn search_properties() -> Value {
    json!({
        "pattern": { "type": "string", "minLength": 1, "description": "The text, or a regular expression with `regex: true`" },
        "regex": { "type": "boolean" },
        "case_sensitive": { "type": "boolean", "description": "Default true" },
        "whole_word": { "type": "boolean" },
    })
}

fn in_selection_property() -> Value {
    json!({ "type": "boolean", "description": "Only what is selected in the open document (`id`; doc_select selects). Refused when nothing is." })
}

/// The selection a search is kept in, when `in_selection` asks for that.
fn search_scope(a: &mut Automation, args: &Value) -> Result<Option<std::ops::Range<usize>>> {
    if args.get("in_selection").and_then(Value::as_bool) != Some(true) {
        return Ok(None);
    }
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document(index) else { return fail("the document disappeared") };
    let selection = doc.editor().primary();
    if selection.is_empty() {
        return fail("nothing is selected: select with doc_select first, or leave out in_selection");
    }
    Ok(Some(selection.start()..selection.end()))
}

/// The tools of this module.
pub(crate) fn tools() -> Vec<ToolDef> {
    let id = json!({ "type": "integer", "minimum": 0, "description": "The document's id" });
    let position = |what: &str| json!({ "type": "integer", "minimum": 1, "description": what });
    vec![
        ToolDef {
            name: "doc_open",
            title: "Open a file",
            description: "Open a file as a document (its encoding, byte-order mark and line endings are kept) and return its id. A file that is already open \
                          is not opened twice.",
            input_schema: object(json!({ "path": { "type": "string", "description": "The file to open" } }), &["path"]),
            read_only: false,
            destructive: false,
            handler: doc_open,
        },
        ToolDef {
            name: "doc_new",
            title: "New document",
            description: "Create an untitled document, optionally with text or from a template, and return its id. A template gives the document its text \
                          and the name it is saved under by default; `xml`, `xml-dtd`, `xsd`, `dtd`, `xslt`, `xquery`, `json`, `json-schema`, `yaml`, `html`, `xhtml` \
                          and `catalog` are the ones there are.",
            input_schema: object(
                json!({
                    "text": { "type": "string", "description": "The first text" },
                    "template": { "type": "string", "description": "The id of a template to start from (not together with text)" }
                }),
                &[],
            ),
            read_only: false,
            destructive: false,
            handler: doc_new,
        },
        ToolDef {
            name: "doc_list",
            title: "List documents",
            description: "The open documents: id, name, path, whether it has unsaved changes, its encoding and line ending.",
            input_schema: object(json!({}), &[]),
            read_only: true,
            destructive: false,
            handler: doc_list,
        },
        ToolDef {
            name: "recent_files",
            title: "Recent files",
            description: "The files opened or saved lately in this session (a tool session starts with none), newest first, at most 12. With `clear` true the list is emptied \
                          after it is read. Only paths are listed; nothing is opened.",
            input_schema: object(json!({ "clear": { "type": "boolean" } }), &[]),
            read_only: false,
            destructive: false,
            handler: recent_files,
        },
        ToolDef {
            name: "doc_text",
            title: "Read a document's text",
            description: "The text of a document, or of the lines from `from_line` to `to_line` (counted from 1, both included). At most 4 MiB are returned.",
            input_schema: object(json!({ "id": id.clone(), "from_line": position("The first line"), "to_line": position("The last line") }), &["id"]),
            read_only: true,
            destructive: false,
            handler: doc_text,
        },
        ToolDef {
            name: "doc_wrap",
            title: "Soft-wrap a document's lines",
            description: "How View ▸ Soft Wrap cuts lines into rows at `width` display columns (at least 16, as in the editor; a tab goes to its stop and a \
                          wide character takes two). For the lines from `from_line` to `to_line` (counted from 1, both included; at most 10000 lines and 4 MiB \
                          of text, and at most 50000 rows in the answer), each row's text and the column it starts at (in characters, from 1), and the \
                          indent the continuation rows are drawn with. The text is not changed.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "width": { "type": "integer", "minimum": 1, "description": "The columns a row holds" },
                    "from_line": position("The first line"),
                    "to_line": position("The last line"),
                }),
                &["id", "width"],
            ),
            read_only: true,
            destructive: false,
            handler: doc_wrap,
        },
        ToolDef {
            name: "doc_whitespace",
            title: "Show a document's whitespace",
            description: "What View ▸ Show Whitespace and View ▸ Indentation Guides show, for the lines from `from_line` to `to_line` (counted from 1, both \
                          included; at most 10000 lines and 4 MiB of text): each line's ending (LF, CRLF or none), its indent in display columns (null for \
                          a blank line), the depth its guides reach (`level`: a blank line takes the depth of the lines around it; a guide stands at every \
                          `step` columns below it), and its runs of spaces, tabs and other Unicode spaces (no-break, em, ideographic, ...: XML does not \
                          count those as whitespace) with their column (in characters, from 1), length and whether they trail. A summary counts the line \
                          endings, lines with trailing blanks, lines whose indent mixes tabs and spaces, and other spaces. The text is not changed.",
            input_schema: object(json!({ "id": id.clone(), "from_line": position("The first line"), "to_line": position("The last line") }), &["id"]),
            read_only: true,
            destructive: false,
            handler: doc_whitespace,
        },
        ToolDef {
            name: "doc_bookmarks",
            title: "Bookmarks",
            description: "The bookmarks of an open document, as Edit ▸ Bookmarks has them: `action` is `list` (the default); `toggle`, `add` or `remove` at `line` \
                          (counted from 1; without it the lines of the carets); `next` or `previous`, which move the caret to the next bookmark (wrapping \
                          round); or `clear`. A bookmark moves with its line as the text is edited, comes back with undo, and is never written into the file. \
                          The result lists each bookmarked line with the start of its text.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "action": { "type": "string", "enum": ["list", "toggle", "add", "remove", "next", "previous", "clear"] },
                    "line": position("The line, for toggle, add and remove"),
                }),
                &["id"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_bookmarks,
        },
        ToolDef {
            name: "doc_view",
            title: "Views of a document",
            description: "The views of an open document, each with its own carets, selections and folds, as the panes of View ▸ Split Editor have them \
                          (the text is one and the same). `action` is `list` (the default); `switch`, which makes `view` (a number from 0 to 3; a new one \
                          starts as a copy of the current one) the view the other tools act on; or `close`, which keeps only `view` (the current one \
                          without it) and numbers it 0. Every edit, undo and redo is carried into all views.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "action": { "type": "string", "enum": ["list", "switch", "close"] },
                    "view": { "type": "integer", "minimum": 0, "maximum": 3 },
                }),
                &["id"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_view,
        },
        ToolDef {
            name: "doc_edit",
            title: "Edit a document",
            description: "Replace parts of a document's text, as one undoable step. Each edit replaces the text from (line, column) up to (end_line, end_column) \
                          with `text` (counted from 1, columns in characters; the end is not included; leave the end out to insert). The edits are read against the \
                          text as it is now, so they must not overlap.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 10000,
                        "items": object(
                            json!({
                                "line": position("Where the replaced text starts"),
                                "column": position("Where the replaced text starts, in characters"),
                                "end_line": position("Where it ends (default: the start)"),
                                "end_column": position("Where it ends, in characters (default: the start)"),
                                "text": { "type": "string", "description": "What goes there" },
                            }),
                            &["line", "column", "text"],
                        ),
                    },
                }),
                &["id", "edits"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_edit,
        },
        ToolDef {
            name: "doc_set_text",
            title: "Replace a document's text",
            description: "Replace the whole text of a document, as one undoable step.",
            input_schema: object(json!({ "id": id.clone(), "text": { "type": "string" } }), &["id", "text"]),
            read_only: false,
            destructive: false,
            handler: doc_set_text,
        },
        ToolDef {
            name: "doc_type",
            title: "Type text",
            description: "Type text into an open document as the keyboard does, with the typing aids: a quote typed after `=` in a tag writes the pair and the closing \
                          quote is stepped over. Typed at the caret, or at `line` and `column` (from 1) when they are given. A line feed is Enter and a tab is Tab. \
                          Returns what was typed and where the caret is. Use doc_edit to replace text without the aids.",
            input_schema: object(
                json!({ "id": id.clone(), "text": { "type": "string", "minLength": 1 }, "line": { "type": "integer", "minimum": 1 }, "column": { "type": "integer", "minimum": 1 } }),
                &["id", "text"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_type,
        },
        ToolDef {
            name: "doc_key",
            title: "Press a key",
            description: "Press Backspace, Delete, Enter, Tab or Shift+Tab in an open document, `times` times (default 1), at the caret or at `line` and `column` (from 1). \
                          Backspace between the quotes of an empty attribute value takes both. Returns where the caret is.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "key": { "type": "string", "enum": ["Backspace", "Delete", "Enter", "Tab", "Shift+Tab"] },
                    "times": { "type": "integer", "minimum": 1, "maximum": 1000 },
                    "line": { "type": "integer", "minimum": 1 },
                    "column": { "type": "integer", "minimum": 1 },
                }),
                &["id", "key"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_key,
        },
        ToolDef {
            name: "doc_element",
            title: "Work with an element",
            description: "Act on the element the caret is in (or the one at `line` and `column`, from 1) in an open document, as one undoable edit. `action` is `rename` \
                          (both its tags, to `name`), `wrap` (the selection, or the caret, in a new element called `name`, default `element`; the selection is \
                          `line`/`column` to `end_line`/`end_column`), `unwrap` (takes its two tags away and keeps what is inside), `select` (selects it) or \
                          `xpath` (returns the path of what is at the place, such as /library/book[2]/title, `…/@id`, `…/comment()` or `…/text()[2]`; a name \
                          in a default namespace is written `*:name`; changes nothing). Returns where the caret is.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "action": { "type": "string", "enum": ["rename", "wrap", "unwrap", "select", "xpath"] },
                    "name": { "type": "string", "minLength": 1 },
                    "line": { "type": "integer", "minimum": 1 },
                    "column": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 },
                    "end_column": { "type": "integer", "minimum": 1 },
                }),
                &["id", "action"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_element,
        },
        ToolDef {
            name: "doc_fold",
            title: "Fold or unfold",
            description: "Fold or unfold stretches of lines of an open document (see xml_folds for what can be folded). `fold` folds the innermost range at the caret (or at \
                          `line` and `column`, from 1) that is not folded; `unfold` opens the innermost folded one; `fold_all` and `unfold_all`; `level` folds the ranges \
                          of that level and nothing else. The text does not change; the result lists what is folded (`first_line` stands for the lines after it up to \
                          `last_line`) and how many lines are shown.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "action": { "type": "string", "enum": ["fold", "unfold", "fold_all", "unfold_all", "level"] },
                    "level": { "type": "integer", "minimum": 1, "description": "For `level`: 1 is the root element" },
                    "line": { "type": "integer", "minimum": 1 },
                    "column": { "type": "integer", "minimum": 1 },
                }),
                &["id", "action"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_fold,
        },
        ToolDef {
            name: "doc_select",
            title: "Select text",
            description: "Put the caret of an open document at `line` and `column` (from 1), or select from there to `end_line` and `end_column`. With `columns` true the selection \
                          is a rectangle (as a drag with Alt makes): on every line between the two, the text from the display column of one end to the display column of the other \
                          (a tab is as wide as it is drawn; a shorter line gets a caret at its end), so that typing edits every line at once. With `occurrences`, then \
                          add to the selection as the Edit menu does: `next` selects the word at the caret, or adds the next occurrence of what is selected; \
                          `all` selects every occurrence. Leave out `line` and `column` to start from the selection there is. Returns where the selection is.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "line": { "type": "integer", "minimum": 1 },
                    "column": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 },
                    "end_column": { "type": "integer", "minimum": 1 },
                    "columns": { "type": "boolean" },
                    "occurrences": { "type": "string", "enum": ["next", "all"] },
                }),
                &["id"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_select,
        },
        ToolDef {
            name: "doc_expand_selection",
            title: "Expand the selection",
            description: "Grow the selection of an open document, `times` times (default 1), by what the syntax says: the word, the value, the attribute, the tag, the content of the element, \
                          the element and the one around it. Starts from `line` and `column` (and `end_line`, `end_column`) when they are given. Returns where the selection is and whether it grew.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "times": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "line": { "type": "integer", "minimum": 1 },
                    "column": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 },
                    "end_column": { "type": "integer", "minimum": 1 },
                }),
                &["id"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_expand_selection,
        },
        ToolDef {
            name: "doc_shrink_selection",
            title: "Shrink the selection",
            description: "Go back one step of doc_expand_selection (not after the text changed or the selection was set another way). Returns where the selection is and whether it shrank.",
            input_schema: object(json!({ "id": id.clone() }), &["id"]),
            read_only: false,
            destructive: false,
            handler: doc_shrink_selection,
        },
        ToolDef {
            name: "doc_toggle_comment",
            title: "Comment out or in",
            description: "Wrap the lines of the selection of an open document in `<!-- -->`, or take the markers off when they are one comment. The selection is the one in the document, or \
                          `line`, `column` (and `end_line`, `end_column`) when given. Refused, with nothing changed, when the text has `--` in it.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "line": { "type": "integer", "minimum": 1 },
                    "column": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 },
                    "end_column": { "type": "integer", "minimum": 1 },
                }),
                &["id"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_toggle_comment,
        },
        ToolDef {
            name: "doc_undo",
            title: "Undo or redo",
            description: "Undo (or, with redo: true, redo) the last change of a document. Returns whether anything was undone.",
            input_schema: object(json!({ "id": id.clone(), "redo": { "type": "boolean" } }), &["id"]),
            read_only: false,
            destructive: false,
            handler: doc_undo,
        },
        ToolDef {
            name: "doc_set_line_endings",
            title: "Convert a document's line endings",
            description: "Write every line break of an open document as `lf`, `crlf` or `cr` (classic Mac OS; a lone CR counts as a break), as one undoable \
                          step that changes only the breaks that differ; new line breaks are written that way from now on. The text of a `cr` document \
                          is given with `\\n` line breaks and saved with CR. Returns how many breaks are written differently.",
            input_schema: object(json!({ "id": id.clone(), "eol": { "type": "string", "enum": ["lf", "crlf", "cr"] } }), &["id", "eol"]),
            read_only: false,
            destructive: false,
            handler: doc_set_line_endings,
        },
        ToolDef {
            name: "doc_quick_fix",
            title: "List or apply the quick fixes of an open document",
            description: "The fixes for the problems of an open document. Of the syntax: renaming a mismatched end tag, closing unclosed elements, quoting an \
                          attribute value, giving a value-less attribute `=\"\"`, escaping & and < and writing `]]&gt;`, removing a duplicate attribute or a stray end tag. \
                          Of a well-formed XML document that its DTD, XML Schema or RELAX NG schema finds fault with (read as `xml_validate` reads it): renaming an element or an attribute \
                          to a close name that is allowed there, removing an attribute, changing a value to one of the enumeration or to the fixed one, adding a \
                          required attribute, and putting in a required element that is missing. Without `apply` it lists them (their `title`, `problem`, \
                          `line` and `column`) and changes nothing. With `apply` (a whole number, from 0, the position in that list) it puts that fix in the text as one \
                          undoable edit and returns where the caret is. `line` and `column` (from 1) keep only the fixes of the problems at that place.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "apply": { "type": "integer", "minimum": 0 },
                    "line": { "type": "integer", "minimum": 1 },
                    "column": { "type": "integer", "minimum": 1 },
                }),
                &["id"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_quick_fix,
        },
        ToolDef {
            name: "doc_set_indent",
            title: "Set how a document indents",
            description: "Indent the new lines of an open document (what Enter writes, Tab, and pretty-printing) with `spaces` (of `size`, 1 to 16; default: the size the document has now) or \
                          with `tabs`. The text is not changed.",
            input_schema: object(
                json!({ "id": id.clone(), "style": { "type": "string", "enum": ["spaces", "tabs"] }, "size": { "type": "integer", "minimum": 1, "maximum": 16 } }),
                &["id", "style"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_set_indent,
        },
        ToolDef {
            name: "doc_set_encoding",
            title: "Change a document's encoding",
            description: "Write the document in another encoding from now on (its XML declaration is brought in line). A byte-order mark is only possible for \
                          UTF-8 and UTF-16.",
            input_schema: object(
                json!({ "id": id.clone(), "encoding": { "type": "string", "description": "A label such as UTF-8, UTF-16LE or windows-1252" }, "bom": { "type": "boolean" } }),
                &["id", "encoding"],
            ),
            read_only: false,
            destructive: false,
            handler: doc_set_encoding,
        },
        ToolDef {
            name: "doc_save",
            title: "Save a document",
            description: "Write a document to its file, or to `path` (the document then belongs to that file). Nothing is replaced silently: a file that changed on disk \
                          since it was read needs force: true; a file with bytes that were not valid cannot be overwritten (save it elsewhere); a character the encoding \
                          cannot hold is an error unless unmappable is \"references\", which writes it as a character reference where XML allows one.",
            input_schema: object(
                json!({
                    "id": id.clone(),
                    "path": { "type": "string", "description": "Where to save (default: the document's own file)" },
                    "force": { "type": "boolean", "description": "Replace the file even though it changed on disk since it was read" },
                    "unmappable": { "type": "string", "enum": ["error", "references"] },
                }),
                &["id"],
            ),
            read_only: false,
            destructive: true,
            handler: doc_save,
        },
        ToolDef {
            name: "doc_close",
            title: "Close a document",
            description: "Close a document. One with unsaved changes is only closed with discard: true.",
            input_schema: object(json!({ "id": id, "discard": { "type": "boolean" } }), &["id"]),
            read_only: false,
            destructive: true,
            handler: doc_close,
        },
        ToolDef {
            name: "doc_find",
            title: "Find text",
            description: "Find text or a regular expression in an open document (`id`), a file (`path`) or text. Returns each match with its position (line and column \
                          from 1), its text (cut after 200 characters, then `text_truncated`), and whether there were more than `limit`. In a regular expression `^` and `$` match at every line.",
            input_schema: {
                let mut properties = source_properties();
                if let Some(map) = properties.as_object_mut() {
                    for (key, value) in search_properties().as_object().into_iter().flatten() {
                        map.insert(key.clone(), value.clone());
                    }
                    map.insert("in_selection".into(), in_selection_property());
                    map.insert(
                        "limit".into(),
                        json!({ "type": "integer", "minimum": 1, "maximum": 10000, "description": "At most this many matches (default 1000)" }),
                    );
                }
                object(properties, &["pattern"])
            },
            read_only: true,
            destructive: false,
            handler: doc_find,
        },
        ToolDef {
            name: "doc_replace",
            title: "Replace text",
            description: "Replace every match of a text or regular expression in an open document, as one undoable step. In a regular expression the replacement may use \
                          $1 or ${name} for groups ($$ is a dollar sign; $1x is group 1 and an x); a group the pattern does not have is refused. Nothing is changed when there are more than 10000 matches or the replacements would add up to more than 16 MiB.",
            input_schema: {
                let mut properties = search_properties();
                if let Some(map) = properties.as_object_mut() {
                    map.insert("id".into(), json!({ "type": "integer", "minimum": 0, "description": "The document's id" }));
                    map.insert("replacement".into(), json!({ "type": "string" }));
                    map.insert("in_selection".into(), in_selection_property());
                }
                object(properties, &["id", "pattern", "replacement"])
            },
            read_only: false,
            destructive: false,
            handler: doc_replace,
        },
        ToolDef {
            name: "xml_wellformed",
            title: "Check well-formedness",
            description: "Check XML 1.0 well-formedness and Namespaces, of an open document (`id`), a file (`path`) or text; for JSON, JSON with comments, JSON5, JSON Lines and \
                          YAML (by name, or `language` for text) the syntax of that language. Returns the counts and the problems with their position and message. An XML text over 32 MiB (up to 256 MiB) is read in large-file mode: `large` is true, and only well-formedness is checked.",
            input_schema: object(language_source_properties(), &[]),
            read_only: true,
            destructive: false,
            handler: xml_wellformed,
        },
        ToolDef {
            name: "xml_matching_tag",
            title: "Find the matching tag",
            description: "The other tag of the element a position is in or next to, in an open document (`id`), a file (`path`) or text: give a position as `line` and \
                          `column` (from 1) or as a byte `offset`. Returns the tag and its name, the other tag and its name, and where the caret would go \
                          (`jump_to`); `match` is null where the position is in no tag, or the tag has no other (an empty-element tag, an element that is not \
                          closed).",
            input_schema: {
                let mut properties = source_and_position_properties();
                add_language(&mut properties);
                object(properties, &[])
            },
            read_only: true,
            destructive: false,
            handler: xml_matching_tag,
        },
        ToolDef {
            name: "xml_folds",
            title: "What can be folded",
            description: "The stretches of lines that can be folded in an open document (`id`), a file (`path`) or text: elements whose content is on lines of their own, \
                          and comments, CDATA sections, processing instructions and DOCTYPEs over several lines. Each has the line that stands for it (`first_line`), the \
                          last line it hides (`last_line`), the line it ends on, its level (1 is the root element) and its kind. In JSON, JSON with comments, JSON5, JSON Lines and \
                          YAML (by name, or `language` for text): the objects and arrays (YAML: blocks and multi-line scalars) over several lines. Lines count from 1.",
            input_schema: object(language_source_properties(), &[]),
            read_only: true,
            destructive: false,
            handler: xml_folds,
        },
        ToolDef {
            name: "xinclude_expand",
            title: "Expand XInclude",
            description: "Expand every `xi:include` of an XML document (an open document `id`, a file `path`, or `text`) into what it names, and return the result as `text`, \
                          how many includes were replaced (`includes`) and the `edits` that make it (the byte range of each outermost include, `start` and `end`, and \
                          its replacement `text`, written with the document's line endings). Relative `href`s are resolved against the document's location, or \
                          against `base` for text; a resource is found as a schema is (open documents, the catalogs, the schemas that ship with the app, and files \
                          through the root confinement; the network only when the session works online). `parse=\"text\"` content is escaped, a resource that \
                          cannot be read uses its `xi:fallback` (an empty one includes nothing), and the fatal errors of XInclude 1.0 are refused with the reason: \
                          an include of the document itself or of one being included, an empty `href` with no `xpointer`, a `parse` that is neither xml nor text. \
                          `xpointer`, `accept` and namespace fixup are not done: an include that asks for an `xpointer` uses its fallback. Nothing is written.",
            input_schema: {
                let mut properties = source_properties();
                if let Some(map) = properties.as_object_mut() {
                    map.insert(
                        "base".into(),
                        json!({ "type": "string", "description": "What relative hrefs are resolved against when the source is text" }),
                    );
                }
                object(properties, &[])
            },
            read_only: true,
            destructive: false,
            handler: xinclude_expand,
        },
        ToolDef {
            name: "xml_outline",
            title: "Outline of the elements",
            description: "The element tree of an open document (`id`), a file (`path`) or text: each element with its depth, name, a hint from its id, name or key \
                          attribute, and where it starts and ends; its `kind` (`element` holds elements, `leaf` text only, `empty` nothing), `children` (the items \
                          directly under it) and `preview` (a leaf's text, white space collapsed, at most 60 characters). For JSON, JSON Lines and YAML (by \
                          name, or `language` for text): each member (and each list entry that is an object or list) with its depth, its name, a look at its \
                          value and its `kind` (`object`, `array`, `string`, `number`, `boolean`, `null`).",
            input_schema: object(language_source_properties(), &[]),
            read_only: true,
            destructive: false,
            handler: xml_outline,
        },
        ToolDef {
            name: "xml_format",
            title: "Pretty-print or minify",
            description: "Change only the white space between nodes (XML) or tokens (JSON, JSONC, JSON5): pretty-print (one node or member per line, indented) or minify. XML text with mixed content and elements with \
                          xml:space=\"preserve\" are left alone, JSON Lines can only be minified, YAML is re-indented (block mappings and sequences to the indent unit, block scalars as a whole, trailing white space removed; comments, anchors, tags, quoting and flow collections stay as they are, the parsed document is checked to be the same) and cannot be minified, HTML is indented only where a browser would show the same page (never inside pre, textarea, script or style) and is not minified, and a document that is not well-formed (or HTML with an element not closed or a stray end tag) is refused. On an open document (`id`) it is one undoable edit; \
                          for a file or text the formatted text is returned and nothing is written.",
            input_schema: {
                let mut properties = language_source_properties();
                if let Some(map) = properties.as_object_mut() {
                    map.insert("minify".into(), json!({ "type": "boolean", "description": "Strip insignificant white space instead of indenting" }));
                    map.insert(
                        "indent".into(),
                        json!({ "type": "integer", "minimum": 0, "maximum": 16, "description": "Spaces per level (default: the document's)" }),
                    );
                    map.insert("tabs".into(), json!({ "type": "boolean", "description": "Indent with tabs" }));
                    map.insert(
                        "indent_sequences".into(),
                        json!({ "type": "string", "enum": ["keep", "indent", "flush"], "description": "YAML: a sequence that is the value of a key stays as written (keep, the default), goes one level deeper than the key (indent) or at the key's indentation (flush)" }),
                    );
                    map.insert("blank_lines".into(), json!({ "type": "string", "enum": ["keep", "remove"], "description": "A run of blank lines between nodes becomes one (keep, the default) or none" }));
                }
                object(properties, &[])
            },
            read_only: false,
            destructive: false,
            handler: xml_format,
        },
        ToolDef {
            name: "json_sort_keys",
            title: "Sort the keys of a JSON object or YAML mapping",
            description: "Sort the keys of the object (JSON, JSONC, JSON5, JSON Lines) or mapping (YAML) at `line` and `column` (from 1: the innermost object whose text, from its key on, holds that place), or with no place (or a place in no object) of every object at the top of the text, of each line of JSON Lines, of each YAML document; `recursive` sorts every object under it too. Keys are compared as they read, in the `order` asked for: `code_point` (the default: by Unicode code point, so digits, then upper case, then lower case), `natural` (the same, with each run of digits compared as the number it is: item2 before item10) or `ignore_case` (by the lower case of the keys; keys that differ only in case keep their order). The sort is stable: repeated keys keep their order. Members move as whole slices of the text with their comments (the comment lines directly above, the comments after them on their line), commas follow the positions, and no other byte changes. Refused: a text with a syntax error, BSON, and a YAML text that would mean something else sorted (an alias before its anchor or naming another anchor, a block scalar gaining or losing a final line break, explicit `?` or complex keys, comments inside a flow mapping). On an open document (`id`) it is one undoable edit; for a file or text the sorted text is returned and nothing is written.",
            input_schema: {
                let mut properties = language_source_properties();
                if let Some(map) = properties.as_object_mut() {
                    map.insert("line".into(), json!({ "type": "integer", "minimum": 1 }));
                    map.insert("column".into(), json!({ "type": "integer", "minimum": 1 }));
                    map.insert("recursive".into(), json!({ "type": "boolean", "description": "Sort every object under the chosen one too" }));
                    map.insert("order".into(), json!({ "type": "string", "enum": ["code_point", "natural", "ignore_case"], "description": "How the keys are compared (default code_point)" }));
                }
                object(properties, &[])
            },
            read_only: false,
            destructive: false,
            handler: json_sort_keys,
        },
    ]
}

fn xinclude_expand(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let source = source(a, args)?;
    if source.language != Language::Xml {
        return fail("xinclude_expand reads XML (an open document or a file is read by its name)");
    }
    if source.text.len() > MAX_TEXT_BYTES {
        return fail("the text is too large to expand");
    }
    let base = text_arg(args, "base")
        .map(str::to_owned)
        .or_else(|| source.path.as_ref().map(|p| xmlcraft_platform::file_uri::uri_of(&p.to_string_lossy())))
        .unwrap_or_default();
    let resolver = crate::validate::schema_resolver(a);
    let expanded =
        xmlcraft_engine::xinclude::expand(&source.text, &base, &resolver).map_err(|e| ToolError::Failed(format!("xinclude_expand: {e}")))?;
    if expanded.text.len() > MAX_TEXT_BYTES {
        return fail(format!("the expanded text has {} bytes; at most {MAX_TEXT_BYTES} are returned", expanded.text.len()));
    }
    let edits: Vec<Value> = expanded.edits.iter().map(|e| json!({ "start": e.range.start, "end": e.range.end, "text": e.text })).collect();
    json_result(json!({
        "text": expanded.text,
        "includes": expanded.includes,
        "edits": edits,
        "lossy": source.lossy,
        "base": base,
    }))
}

// --- helpers -------------------------------------------------------------------------------------------------------------------

pub(crate) fn id_arg(args: &Value) -> Result<u64> {
    args.get("id").and_then(Value::as_u64).ok_or_else(|| ToolError::InvalidArgs("id is required".into()))
}

pub(crate) fn text_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// The index of the document with this id.
pub(crate) fn index_of(a: &Automation, id: u64) -> Result<usize> {
    a.session.position_of(id).ok_or_else(|| ToolError::Failed(format!("no document has the id {id} (doc_list shows the open ones)")))
}

pub(crate) fn describe(doc: &Document) -> Value {
    let encoding = doc.encoding();
    let endings = doc.line_endings();
    json!({
        "id": doc.id(),
        "name": doc.name(),
        "path": doc.path().map(|p| p.display().to_string()),
        "dirty": doc.is_dirty(),
        "lossy": doc.is_lossy(),
        "bytes": doc.editor().buffer().len(),
        "lines": doc.editor().buffer().line_count(),
        "encoding": encoding.encoding.name(),
        "bom": encoding.bom,
        "line_ending": doc.editor().settings().eol.label(),
        "mixed_line_endings": endings.is_mixed(),
    })
}

pub(crate) fn json_result(value: Value) -> Result<Vec<Content>> {
    Ok(vec![Content::Json(value)])
}

/// The place in `text` that `line` and `column` (from 1) or `offset` (a byte offset on a character boundary) name.
pub(crate) fn position_arg(text: &str, buffer: &Buffer, args: &Value) -> Result<usize> {
    match args.get("offset").and_then(Value::as_u64) {
        Some(offset) => usize::try_from(offset)
            .ok()
            .filter(|o| *o <= text.len() && text.is_char_boundary(*o))
            .ok_or_else(|| ToolError::InvalidArgs(format!("offset: not a position in the text ({} bytes, on a character boundary)", text.len()))),
        None => offset_from(buffer, args.get("line").and_then(Value::as_u64), args.get("column").and_then(Value::as_u64), "position"),
    }
}

/// A 1-based (line, column) argument pair to an offset; the end defaults to the start.
fn offset_from(buffer: &Buffer, line: Option<u64>, column: Option<u64>, what: &str) -> Result<usize> {
    let to_index = |v: Option<u64>, name: &str| -> Result<usize> {
        let v = v.ok_or_else(|| ToolError::InvalidArgs(format!("{what}: {name} is missing")))?;
        usize::try_from(v.saturating_sub(1)).map_err(|_| ToolError::InvalidArgs(format!("{what}: {name} is too large")))
    };
    let (line, col) = (to_index(line, "line")?, to_index(column, "column")?);
    if line >= buffer.line_count() {
        return fail(format!("{what}: the document has {} lines, there is no line {}", buffer.line_count(), line + 1));
    }
    Ok(buffer.offset_of(Position { line, col }))
}

pub(crate) fn position_json(buffer: &Buffer, offset: usize) -> (usize, usize) {
    let p = buffer.position(offset);
    (p.line + 1, p.col + 1)
}

pub(crate) fn severity_name(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

fn problem_json(buffer: &Buffer, d: &Diagnostic) -> Value {
    let (line, column) = position_json(buffer, d.span.start);
    let (end_line, end_column) = position_json(buffer, d.span.end);
    json!({
        "severity": severity_name(d.severity()),
        "code": d.code.key(),
        "message": d.message(),
        "line": line, "column": column, "end_line": end_line, "end_column": end_column,
        "start": d.span.start, "end": d.span.end,
    })
}

/// The XML a tool works on: the text, and the open document it came from.
pub(crate) struct Source {
    pub(crate) text: String,
    /// What the text is written in.
    pub(crate) language: Language,
    pub(crate) id: Option<u64>,
    /// A file whose bytes were not valid in its encoding was read (they are shown as U+FFFD).
    pub(crate) lossy: bool,
    /// Where it is, when it is a file (the document is saved, or it was named by `path`).
    pub(crate) path: Option<std::path::PathBuf>,
}

pub(crate) fn source(a: &Automation, args: &Value) -> Result<Source> {
    let id = args.get("id").and_then(Value::as_u64);
    let path = text_arg(args, "path");
    let text = text_arg(args, "text");
    match (id, path, text) {
        (Some(id), None, None) => {
            let doc = a.session.document(index_of(a, id)?).ok_or_else(|| ToolError::Failed(format!("no document has the id {id}")))?;
            Ok(Source {
                text: doc.editor().text(),
                language: doc.language(),
                id: Some(id),
                lossy: doc.is_lossy(),
                path: doc.path().map(std::path::Path::to_path_buf),
            })
        }
        (None, Some(path), None) => {
            let path = a.confinement.resolve_read(path)?;
            let loaded = xmlcraft_platform::files::read_file(&path).map_err(|e| ToolError::Failed(format!("{}: {e}", path.display())))?;
            let language = path.file_name().map_or(Language::Xml, |n| Language::of_name(&n.to_string_lossy()));
            // A BSON file is read as the Extended JSON text of its documents, the text it is edited as.
            if language == Language::Bson && !loaded.bytes.is_empty() {
                let documents =
                    xmlcraft_bson::read_all(&loaded.bytes).map_err(|e| ToolError::Failed(format!("{}: not a BSON file ({e})", path.display())))?;
                let (text, _) =
                    xmlcraft_bson::to_text(&documents, true).map_err(|e| ToolError::Failed(format!("{}: {}", path.display(), e.message)))?;
                return Ok(Source { text, language, id: None, lossy: false, path: Some(path) });
            }
            // A PDF is read as the XML embedded in it and an Avro file as its records, the text each is edited as in the window.
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf") || e.eq_ignore_ascii_case("avro")) {
                let doc = xmlcraft_engine::Document::from_bytes(0, Some(path.clone()), &loaded.bytes, None)
                    .map_err(|e| ToolError::Failed(format!("{}: {e}", path.display())))?;
                return Ok(Source { text: doc.editor().text(), language: doc.language(), id: None, lossy: doc.is_lossy(), path: Some(path) });
            }
            let decoded = decode(&loaded.bytes, &sniff(&loaded.bytes));
            Ok(Source { text: decoded.text, language, id: None, lossy: decoded.lossy, path: Some(path) })
        }
        (None, None, Some(text)) => Ok(Source { text: text.to_owned(), language: language_arg(args)?, id: None, lossy: false, path: None }),
        _ => Err(ToolError::InvalidArgs("give exactly one of id, path and text".into())),
    }
}

fn language_arg(args: &Value) -> Result<Language> {
    use xmlcraft_engine::language::JsonFlavor;
    Ok(match text_arg(args, "language") {
        None | Some("xml") => Language::Xml,
        Some("json") => Language::Json(JsonFlavor::Json),
        Some("jsonc") => Language::Json(JsonFlavor::Jsonc),
        Some("json5") => Language::Json(JsonFlavor::Json5),
        Some("jsonl") => Language::Json(JsonFlavor::Lines),
        Some("yaml") => Language::Yaml,
        Some("bson") => Language::Bson,
        Some("html") => Language::Html,
        Some("dtd") => Language::Dtd,
        Some("rnc") => Language::RelaxNgCompact,
        Some(other) => {
            return Err(ToolError::InvalidArgs(format!("language is xml, json, jsonc, json5, jsonl, yaml, bson, html, dtd or rnc, not {other:?}")));
        }
    })
}

pub(crate) fn analysis_of(source: &Source) -> Result<Analysis> {
    let analysis = analyze_as(source.language, &source.text, 0);
    match analysis.skipped {
        Some(Skipped::TooLarge) => fail("the text is too large to analyse"),
        Some(Skipped::Failed | Skipped::Cancelled) => fail("the analysis failed (a bug); nothing was changed"),
        None => Ok(analysis),
    }
}

// --- documents ---------------------------------------------------------------------------------------------------------------

fn doc_open(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let path = text_arg(args, "path").unwrap_or_default();
    let path = a.confinement.resolve_read(path)?;
    let loaded = xmlcraft_platform::files::read_file(&path).map_err(|e| ToolError::Failed(format!("{}: {e}", path.display())))?;
    let before = a.session.documents().len();
    let index = a.session.open(Some(path), &loaded.bytes, Some(loaded.stamp)).map_err(|e| ToolError::Failed(e.to_string()))?;
    let opened_now = a.session.documents().len() > before;
    let Some(doc) = a.session.document(index) else { return fail("the document disappeared") };
    let mut value = describe(doc);
    value["already_open"] = json!(!opened_now);
    json_result(value)
}

fn doc_new(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let template = match args.get("template").and_then(Value::as_str) {
        Some(id) => match xmlcraft_engine::templates::template(id) {
            Some(template) => Some(template),
            None => {
                let known: Vec<&str> = xmlcraft_engine::templates::TEMPLATES.iter().map(|t| t.id).collect();
                return fail(format!("there is no template {id:?}; the templates are {}", known.join(", ")));
            }
        },
        None => None,
    };
    if template.is_some() && text_arg(args, "text").is_some() {
        return fail("give a template or a text, not both");
    }
    let eol = a.session.editor_preferences().new_line_ending;
    let index = a.session.new_document();
    if let Some(doc) = a.session.document_mut(index) {
        match (template, text_arg(args, "text")) {
            (Some(template), _) => {
                doc.name_untitled(template.name);
                doc.load_generated(template.text, eol);
            }
            (None, Some(text)) => doc.load_written(text),
            (None, None) => {}
        }
    }
    let Some(doc) = a.session.document(index) else { return fail("the document disappeared") };
    json_result(describe(doc))
}

fn doc_list(a: &mut Automation, _: &Value) -> Result<Vec<Content>> {
    let documents: Vec<Value> = a.session.documents().iter().map(describe).collect();
    json_result(json!({ "documents": documents, "count": documents.len() }))
}

fn recent_files(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let files: Vec<String> = a.session.recent().paths().iter().map(|path| path.display().to_string()).collect();
    if flag(args, "clear") {
        a.session.clear_recent();
    }
    json_result(json!({ "files": files, "count": files.len(), "cleared": flag(args, "clear") }))
}

fn doc_text(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document(index) else { return fail("the document disappeared") };
    let buffer = doc.editor().buffer();
    let line_count = buffer.line_count();
    let from = args.get("from_line").and_then(Value::as_u64).map_or(1, |v| usize::try_from(v).unwrap_or(usize::MAX));
    let to = args.get("to_line").and_then(Value::as_u64).map_or(line_count, |v| usize::try_from(v).unwrap_or(usize::MAX)).min(line_count);
    if from > to {
        return fail(format!("from_line {from} is after to_line {to} (the document has {line_count} lines)"));
    }
    let start = buffer.line_start(from - 1).unwrap_or(buffer.len());
    let end = buffer.line_range_with_break(to - 1).map_or(buffer.len(), |r| r.end);
    if end.saturating_sub(start) > MAX_TEXT_BYTES {
        return fail(format!("that is {} bytes; at most {MAX_TEXT_BYTES} are returned at once (ask for fewer lines)", end - start));
    }
    let text = buffer.slice(start..end).map_err(|e| ToolError::Failed(e.to_string()))?;
    json_result(json!({ "id": doc.id(), "text": text, "from_line": from, "to_line": to, "lines": line_count }))
}

use xmlcraft_editor::wrap::MIN_WRAP_COLUMNS;

const MAX_WRAP_LINES: usize = 10_000;
/// At most this many rows are returned at once: a few megabytes of text at 16 columns would otherwise be hundreds of thousands of
/// JSON objects.
const MAX_WRAP_ROWS: usize = 50_000;

fn doc_wrap(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document(index) else { return fail("the document disappeared") };
    let Some(width) = args.get("width").and_then(Value::as_u64) else { return Err(ToolError::InvalidArgs("width: a number of columns".into())) };
    let width = usize::try_from(width).unwrap_or(usize::MAX).max(MIN_WRAP_COLUMNS);
    let tab = doc.editor().settings().tab_width;
    let buffer = doc.editor().buffer();
    let line_count = buffer.line_count();
    let from = args.get("from_line").and_then(Value::as_u64).map_or(1, |v| usize::try_from(v).unwrap_or(usize::MAX)).max(1);
    let to = args.get("to_line").and_then(Value::as_u64).map_or(line_count, |v| usize::try_from(v).unwrap_or(usize::MAX)).min(line_count);
    if from > to {
        return fail(format!("from_line {from} is after to_line {to} (the document has {line_count} lines)"));
    }
    if to - from >= MAX_WRAP_LINES {
        return fail(format!("that is {} lines; at most {MAX_WRAP_LINES} are wrapped at once (ask for fewer lines)", to - from + 1));
    }
    let start = buffer.line_start(from - 1).unwrap_or(buffer.len());
    let end = buffer.line_range(to - 1).map_or(buffer.len(), |r| r.end);
    if end.saturating_sub(start) > MAX_TEXT_BYTES {
        return fail(format!("that is {} bytes; at most {MAX_TEXT_BYTES} are wrapped at once (ask for fewer lines)", end - start));
    }
    let mut lines = Vec::new();
    let mut row_total = 0usize;
    for line in from - 1..to {
        let text = buffer.line_text(line).unwrap_or_default();
        // Counted before the rows are built, so a request over the cap costs no more than counting.
        row_total = row_total.saturating_add(xmlcraft_editor::wrap::row_count(&text, width, tab));
        if row_total > MAX_WRAP_ROWS {
            return fail(format!(
                "lines {from} to {} already make more than {MAX_WRAP_ROWS} rows at {width} columns; at most {MAX_WRAP_ROWS} are returned at once (ask for fewer lines or a wider width)",
                line + 1
            ));
        }
        let wrapped = xmlcraft_editor::wrap::wrap_line(&text, width, tab);
        let rows: Vec<Value> = (0..wrapped.rows.len())
            .map(|row| {
                let range = wrapped.range(row, text.len());
                let column = text.get(..range.start).map_or(0, |before| before.chars().count()) + 1;
                json!({ "column": column, "text": text.get(range).unwrap_or_default() })
            })
            .collect();
        lines.push(json!({ "line": line + 1, "indent": wrapped.indent, "rows": rows }));
    }
    json_result(json!({ "id": doc.id(), "width": width, "tab_width": tab, "from_line": from, "to_line": to, "lines": lines }))
}

/// At most this many runs of blanks are listed at once (lines of alternating words would otherwise make millions of them).
const MAX_BLANK_RUNS: usize = 50_000;

fn doc_whitespace(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document(index) else { return fail("the document disappeared") };
    let settings = doc.editor().settings();
    let step = guide_step(settings.tab_width, settings.indent_size, settings.use_tabs);
    let buffer = doc.editor().buffer();
    let line_count = buffer.line_count();
    let from = args.get("from_line").and_then(Value::as_u64).map_or(1, |v| usize::try_from(v).unwrap_or(usize::MAX)).max(1);
    let to = args.get("to_line").and_then(Value::as_u64).map_or(line_count, |v| usize::try_from(v).unwrap_or(usize::MAX)).min(line_count);
    if from > to {
        return fail(format!("from_line {from} is after to_line {to} (the document has {line_count} lines)"));
    }
    if to - from >= MAX_WRAP_LINES {
        return fail(format!("that is {} lines; at most {MAX_WRAP_LINES} are looked at once (ask for fewer lines)", to - from + 1));
    }
    let start = buffer.line_start(from - 1).unwrap_or(buffer.len());
    let end = buffer.line_range(to - 1).map_or(buffer.len(), |r| r.end);
    if end.saturating_sub(start) > MAX_TEXT_BYTES {
        return fail(format!("that is {} bytes; at most {MAX_TEXT_BYTES} are looked at once (ask for fewer lines)", end - start));
    }
    let mut indentation = Indentation::new(buffer, settings.tab_width, step);
    let (mut lf, mut crlf, mut trailing_lines, mut mixed_lines, mut other_spaces, mut run_total) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let mut lines = Vec::new();
    for line in from - 1..to {
        let text = buffer.line_text(line).unwrap_or_default();
        // (start column, length, kind, character) of each run; a run is of one character.
        let mut runs: Vec<(usize, usize, Blank, char)> = Vec::new();
        let mut last_ink = 0usize;
        for (i, c) in text.chars().enumerate() {
            let column = i + 1;
            let Some(kind) = Blank::of(c) else {
                last_ink = column;
                continue;
            };
            other_spaces += usize::from(kind == Blank::Other);
            match runs.last_mut() {
                Some(run) if run.3 == c && run.0 + run.1 == column => run.1 += 1,
                _ => {
                    run_total += 1;
                    if run_total > MAX_BLANK_RUNS {
                        return fail(format!("more than {MAX_BLANK_RUNS} runs of blanks by line {}; ask for fewer lines", line + 1));
                    }
                    runs.push((column, 1, kind, c));
                }
            }
        }
        let lead: Vec<char> = text.chars().take_while(|c| matches!(c, ' ' | '\t')).collect();
        mixed_lines += usize::from(lead.contains(&' ') && lead.contains(&'\t'));
        trailing_lines += usize::from(runs.iter().any(|run| run.0 > last_ink));
        // (The `\n` in the buffer of a CR document are CR in the file.)
        let ending = line_end(buffer, line).map(|end| if settings.eol == Eol::Cr && end == Eol::Lf { Eol::Cr } else { end });
        match ending {
            Some(Eol::Lf) => lf += 1,
            Some(Eol::CrLf) => crlf += 1,
            _ => {}
        }
        let blanks: Vec<Value> = runs
            .iter()
            .map(|&(column, count, kind, c)| {
                let kind_name = match kind {
                    Blank::Space => "space",
                    Blank::Tab => "tab",
                    Blank::Other => "other",
                };
                let mut run = json!({ "column": column, "count": count, "kind": kind_name, "trailing": column > last_ink });
                if kind == Blank::Other
                    && let Some(map) = run.as_object_mut()
                {
                    map.insert("codepoint".into(), json!(format!("U+{:04X}", u32::from(c))));
                }
                run
            })
            .collect();
        lines.push(json!({
            "line": line + 1,
            "end": ending.map(Eol::label),
            "indent": indent_columns(buffer, line, settings.tab_width),
            "level": indentation.level(line),
            "blanks": blanks,
        }));
    }
    json_result(json!({
        "id": doc.id(),
        "from_line": from,
        "to_line": to,
        "line_count": line_count,
        "tab_width": settings.tab_width,
        "step": step,
        "summary": {
            "lf": lf,
            "crlf": crlf,
            "lines_with_trailing_blanks": trailing_lines,
            "lines_with_mixed_indent": mixed_lines,
            "other_spaces": other_spaces,
        },
        "lines": lines,
    }))
}

fn doc_edit(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let mut edits = Vec::new();
    for (i, e) in args.get("edits").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let what = format!("edit {}", i + 1);
        let get = |k: &str| e.get(k).and_then(Value::as_u64);
        let buffer = doc.editor().buffer();
        let start = offset_from(buffer, get("line"), get("column"), &what)?;
        let end = if get("end_line").is_some() || get("end_column").is_some() {
            offset_from(buffer, get("end_line").or(get("line")), get("end_column").or(get("column")), &what)?
        } else {
            start
        };
        if end < start {
            return fail(format!("{what}: the end is before the start"));
        }
        edits.push(Edit::replace(start..end, text_arg(e, "text").unwrap_or_default().to_owned()));
    }
    edits.sort_by_key(|e| (e.range.start, e.range.end));
    if edits.windows(2).any(|w| w[0].range.end > w[1].range.start) {
        return fail("the edits overlap");
    }
    let changed = doc.editor_mut().apply_edits(&edits);
    json_result(json!({ "changed": changed, "document": describe(doc) }))
}

/// Put the caret at the `line` and `column` (from 1) of `args`, when they are given (both or neither).
pub(crate) fn place_caret(doc: &mut Document, args: &Value) -> Result<()> {
    match (args.get("line"), args.get("column")) {
        (None, None) => return Ok(()),
        (Some(_), Some(_)) => {}
        _ => return Err(ToolError::InvalidArgs("line and column go together: give both, or neither for the caret".into())),
    }
    let at = offset_from(doc.editor().buffer(), args.get("line").and_then(Value::as_u64), args.get("column").and_then(Value::as_u64), "position")?;
    doc.editor_mut().place_caret(at, false);
    Ok(())
}

/// Put the selection at `line`/`column` (to `end_line`/`end_column` when those are given), when they are given.
fn place_selection(doc: &mut Document, args: &Value) -> Result<()> {
    match (args.get("end_line"), args.get("end_column")) {
        (None, None) => return place_caret(doc, args),
        (Some(_), Some(_)) => {}
        _ => return Err(ToolError::InvalidArgs("end_line and end_column go together: give both, or neither".into())),
    }
    let buffer = doc.editor().buffer();
    let from = offset_from(buffer, args.get("line").and_then(Value::as_u64), args.get("column").and_then(Value::as_u64), "start")?;
    let to = offset_from(buffer, args.get("end_line").and_then(Value::as_u64), args.get("end_column").and_then(Value::as_u64), "end")?;
    doc.editor_mut().set_selection(from, to);
    Ok(())
}

fn doc_select(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    if flag(args, "columns") {
        if args.get("end_line").is_none() || args.get("end_column").is_none() {
            return Err(ToolError::InvalidArgs("columns needs end_line and end_column: the other corner of the rectangle".into()));
        }
        let buffer = doc.editor().buffer();
        let from = offset_from(buffer, args.get("line").and_then(Value::as_u64), args.get("column").and_then(Value::as_u64), "start")?;
        let to = offset_from(buffer, args.get("end_line").and_then(Value::as_u64), args.get("end_column").and_then(Value::as_u64), "end")?;
        doc.editor_mut().select_columns(from, to);
    } else if args.get("line").is_none() && args.get("column").is_none() && args.get("occurrences").is_none() {
        return Err(ToolError::InvalidArgs("give line and column, or occurrences".into()));
    } else {
        place_selection(doc, args)?;
    }
    match text_arg(args, "occurrences") {
        Some("next") => {
            doc.editor_mut().select_next_occurrence();
        }
        Some("all") => {
            let editor = doc.editor_mut();
            if editor.primary().is_empty() {
                editor.select_next_occurrence();
            }
            let primary = editor.primary();
            let text = editor.buffer().slice(primary.start()..primary.end()).map_err(|e| ToolError::Failed(e.to_string()))?;
            // (No word at the caret: nothing to look for.)
            if !text.is_empty() {
                let matcher = Matcher::new(&Query::text(&text)).map_err(|e| ToolError::Failed(e.to_string()))?;
                if editor.select_all_matches(&matcher).is_none() {
                    return fail(format!("there are more than {MAX_MATCHES} occurrences: none were selected"));
                }
            }
        }
        _ => {}
    }
    json_result(json!({ "carets": carets_json(doc) }))
}

fn doc_expand_selection(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    place_selection(doc, args)?;
    let times = args.get("times").and_then(Value::as_u64).map_or(1, |t| usize::try_from(t).unwrap_or(1)).min(100);
    let mut grew = false;
    for _ in 0..times {
        grew |= doc.editor_mut().expand_selection();
    }
    json_result(json!({ "grew": grew, "carets": carets_json(doc) }))
}

fn doc_shrink_selection(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let shrank = doc.editor_mut().shrink_selection();
    json_result(json!({ "shrank": shrank, "carets": carets_json(doc) }))
}

fn doc_toggle_comment(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let before = doc.editor().selections();
    place_selection(doc, args)?;
    let changed = match doc.editor_mut().toggle_comment() {
        Ok(changed) => changed,
        Err(refused) => {
            // Nothing is changed: not the text, and not where the selection was either.
            doc.editor_mut().set_selections(&before);
            return Err(ToolError::Failed(format!("{refused}: nothing was changed")));
        }
    };
    json_result(json!({ "changed": changed, "carets": carets_json(doc), "document": describe(doc) }))
}

/// Where the carets of `doc` are, as the tools write positions.
pub(crate) fn carets_json(doc: &Document) -> Vec<Value> {
    let buffer = doc.editor().buffer();
    doc.editor().carets().iter().map(|c| range_json(buffer, &(c.start()..c.end()))).collect()
}

/// The most characters `doc_type` types in one call.
const MAX_TYPED: usize = 100_000;

fn doc_type(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let text = text_arg(args, "text").unwrap_or_default();
    if text.chars().count() > MAX_TYPED {
        return fail(format!("at most {MAX_TYPED} characters can be typed at once (use doc_edit for more)"));
    }
    // What is typed is checked first: a call that cannot be done does nothing. A line break of any kind is one Enter.
    if let Some(c) = text.chars().find(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r')) {
        return fail(format!("the control character U+{:04X} cannot be typed", u32::from(c)));
    }
    place_caret(doc, args)?;
    // As in the window: typing in the name of a tag renames the other tag of the element too.
    doc.link_tag_names();
    let mut typed = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let editor = doc.editor_mut();
        match c {
            '\r' | '\n' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                let _ = editor.insert_newline();
            }
            // (As in the window: inside a snippet, Tab moves to its next stop.)
            '\t' => {
                if !editor.next_stop() {
                    editor.indent();
                }
            }
            c => drop(editor.type_input(&c.to_string())),
        }
        typed += 1;
    }
    json_result(json!({ "typed": typed, "carets": carets_json(doc), "document": describe(doc) }))
}

fn doc_key(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let key = text_arg(args, "key").unwrap_or_default();
    let times = args.get("times").and_then(Value::as_u64).map_or(1, |t| usize::try_from(t).unwrap_or(1)).min(1000);
    place_caret(doc, args)?;
    doc.link_tag_names();
    for _ in 0..times {
        let editor = doc.editor_mut();
        match key {
            "Backspace" => drop(editor.backspace()),
            "Delete" => drop(editor.delete_forward()),
            "Enter" => drop(editor.insert_newline()),
            "Tab" => {
                if !editor.next_stop() {
                    editor.indent();
                }
            }
            "Shift+Tab" => {
                if !editor.previous_stop() {
                    editor.outdent();
                }
            }
            other => return fail(format!("{other}: no such key (Backspace, Delete, Enter, Tab, Shift+Tab)")),
        }
    }
    json_result(json!({ "carets": carets_json(doc), "document": describe(doc) }))
}

fn doc_element(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    use xmlcraft_engine::elements;
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let action = text_arg(args, "action").unwrap_or_default();
    if action == "wrap" {
        // The name first: a call that is refused leaves the selection where it was.
        let name = text_arg(args, "name").unwrap_or("element");
        if !elements::is_element_name(name) {
            return fail(format!("{name}: not an element name"));
        }
        if name.len() > xmlcraft_editor::MAX_LINKED_NAME {
            return fail(format!("the name is too long (at most {} bytes)", xmlcraft_editor::MAX_LINKED_NAME));
        }
        place_selection(doc, args)?;
        if !doc.editor_mut().wrap_selection_in_tag(name) {
            return fail("wrapping needs one caret or one selection");
        }
        return json_result(json!({ "carets": carets_json(doc), "document": describe(doc) }));
    }
    place_caret(doc, args)?;
    let text = doc.editor().text();
    let analysis = analyze(&text, 0);
    if analysis.skipped.is_some() {
        return fail("the text is too large to analyse, or the analysis failed: nothing was changed");
    }
    if analysis.outline_truncated {
        return fail("the document has too many elements for this tool");
    }
    let caret = doc.editor().primary().start();
    let Some((position, item)) = elements::innermost(&analysis.outline, caret).and_then(|i| analysis.outline.get(i).map(|item| (i, item))) else {
        return fail("the caret is not in an element");
    };
    match action {
        "rename" => {
            let Some(name) = text_arg(args, "name") else { return Err(ToolError::InvalidArgs("rename needs a name".into())) };
            let edits = elements::rename_edits(&text, item, name).map_err(|e| match e {
                elements::RenameError::NotAName => ToolError::Failed(format!("{name}: not an element name")),
                elements::RenameError::Unchanged => ToolError::Failed(format!("{name}: the element has that name already")),
            })?;
            if !doc.editor_mut().apply_edits(&edits) {
                return fail("the text could not be changed");
            }
        }
        "unwrap" => {
            if !doc.editor_mut().apply_edits(&elements::unwrap_edits(item)) {
                return fail("the text could not be changed");
            }
        }
        "select" => {
            let range = elements::element_range(item);
            doc.editor_mut().set_selection(range.start, range.end);
        }
        "xpath" => {
            // (The attribute, comment or piece of mixed text at the place has a path of its own; a page is read by its own rules.)
            let found = if doc.language() == Language::Xml { node_path(&text, caret) } else { elements::xpath(&analysis.outline, position) };
            let Some(path) = found else { return fail("nothing with a path is there") };
            return json_result(json!({ "xpath": path, "element": item.name, "carets": carets_json(doc), "document": describe(doc) }));
        }
        other => return fail(format!("{other}: no such action (rename, wrap, unwrap, select, xpath)")),
    }
    json_result(json!({ "carets": carets_json(doc), "document": describe(doc) }))
}

fn doc_set_line_endings(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let eol = match text_arg(args, "eol") {
        Some("lf") => xmlcraft_text::eol::Eol::Lf,
        Some("crlf") => xmlcraft_text::eol::Eol::CrLf,
        Some("cr") => xmlcraft_text::eol::Eol::Cr,
        other => return Err(ToolError::InvalidArgs(format!("eol is lf, crlf or cr, not {other:?}"))),
    };
    let changed = doc.editor_mut().convert_line_endings(eol);
    json_result(json!({ "changed": changed, "document": describe(doc) }))
}

/// The most validity problems whose fixes `doc_quick_fix` works out, and the most of those fixes it lists.
const MAX_FIXED_PROBLEMS: usize = 500;
const MAX_VALIDITY_FIXES: usize = 200;

fn doc_quick_fix(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document(index) else { return fail("the document disappeared") };
    let text = doc.editor().text();
    let language = doc.language();
    let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let settings = doc.editor().settings().clone();
    let analysis = xmlcraft_engine::analysis::analyze_as(language, &text, 0);
    if analysis.skipped.is_some() {
        return fail("the text is too large to analyse, or the analysis failed: nothing was changed");
    }
    let at = match (args.get("line"), args.get("column")) {
        (None, None) => None,
        (Some(_), Some(_)) => Some(offset_from(
            doc.editor().buffer(),
            args.get("line").and_then(Value::as_u64),
            args.get("column").and_then(Value::as_u64),
            "position",
        )?),
        _ => return Err(ToolError::InvalidArgs("line and column go together: give both, or neither for every problem".into())),
    };
    let there = |d: &Diagnostic| at.is_none_or(|offset| d.span.start <= offset && offset < d.span.end.max(d.span.start.saturating_add(1)));
    let mut found = Vec::new();
    for d in analysis.diagnostics.iter().filter(|d| there(d)) {
        for fix in xmlcraft_engine::quickfix::quick_fixes_for(language, &text, d, &analysis.diagnostics) {
            found.push((d.clone(), fix));
        }
    }
    // What the DTD or the schema finds wrong, which is looked for in a text that is well-formed.
    if language == Language::Xml && analysis.error_count() == 0 {
        let resolver = crate::validate::schema_resolver(a);
        let mut loader = xmlcraft_dtd::ResolvingSubsetLoader::new(&resolver);
        let mut schemas = xmlcraft_xsd::ResolvingLoader::new(&resolver);
        let mut validation = xmlcraft_engine::validation::validate(&text, 0, &location, &mut loader, &mut schemas);
        if text.contains("xml-model") {
            validation = xmlcraft_engine::relaxng::with_problems(validation, 0, &text, &location, &resolver);
        }
        let problems: Vec<&Diagnostic> = validation.in_document().filter(|d| there(d)).take(MAX_FIXED_PROBLEMS).collect();
        let rules = (!problems.is_empty())
            .then(|| {
                xmlcraft_engine::validity_fix::rules_of(&text, &location, &mut loader, &mut schemas)
                    .or_else(|| xmlcraft_engine::validity_fix::relaxng_rules(&text, &location, &resolver))
            })
            .flatten();
        let indent = if settings.use_tabs { "\t".to_owned() } else { " ".repeat(settings.indent_size.clamp(1, 16)) };
        let fixer = rules.and_then(|rules| Some((ValidityFixer::new(text.clone(), &indent, settings.eol.in_buffer().as_str())?, rules)));
        if let Some((fixer, rules)) = fixer {
            let mut listed: Vec<(Diagnostic, QuickFix)> = Vec::new();
            for d in problems {
                for fix in fixer.fixes(rules.rules(), d) {
                    if listed.len() < MAX_VALIDITY_FIXES && !listed.iter().any(|(_, f)| *f == fix) {
                        listed.push((d.clone(), fix));
                    }
                }
            }
            found.extend(listed);
        }
    }
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    if let Some(n) = args.get("apply") {
        let n = n.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| ToolError::InvalidArgs("apply is a whole number from 0".into()))?;
        let Some((_, fix)) = found.get(n) else { return fail(format!("there is no fix number {n}: there are {}", found.len())) };
        if !doc.editor_mut().apply_edits(&fix.edits) {
            return fail("the text could not be changed");
        }
        if let Some(caret) = fix.caret.filter(|c| *c <= doc.editor().buffer().len()) {
            doc.editor_mut().set_selection(caret, caret);
        }
        return json_result(json!({ "applied": fix.title, "carets": carets_json(doc), "document": describe(doc) }));
    }
    let buffer = doc.editor().buffer();
    let list: Vec<Value> = found
        .iter()
        .enumerate()
        .map(|(i, (d, fix))| {
            let position = buffer.position(d.span.start.min(buffer.len()));
            json!({ "index": i, "title": fix.title, "problem": d.message(), "line": position.line + 1, "column": position.col + 1 })
        })
        .collect();
    json_result(json!({ "fixes": list, "count": list.len() }))
}

fn doc_set_indent(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let tabs = match text_arg(args, "style") {
        Some("spaces") => false,
        Some("tabs") => true,
        other => return Err(ToolError::InvalidArgs(format!("style is spaces or tabs, not {other:?}"))),
    };
    let size = match args.get("size") {
        None => doc.editor().settings().indent_size,
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=16).contains(n))
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| ToolError::InvalidArgs("size is a whole number from 1 to 16".into()))?,
    };
    let mut settings = doc.editor().settings().clone();
    settings.use_tabs = tabs;
    settings.indent_size = size;
    doc.editor_mut().set_settings(settings);
    json_result(json!({ "style": if tabs { "tabs" } else { "spaces" }, "size": size, "document": describe(doc) }))
}

fn fold_json(range: &FoldRange) -> Value {
    json!({
        "first_line": range.first_line + 1, "last_line": range.last_line + 1, "end_line": range.end_line + 1,
        "level": range.level, "kind": range.kind.name(),
    })
}

fn xml_folds(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let source = source(a, args)?;
    let analysis = analysis_of(&source)?;
    let folds: Vec<Value> = analysis.folds.iter().map(fold_json).collect();
    json_result(json!({
        "folds": folds, "count": folds.len(), "truncated": analysis.folds_truncated,
        "well_formed": analysis.is_well_formed(), "lossy": source.lossy,
    }))
}

fn doc_fold(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let action = match text_arg(args, "action").unwrap_or_default() {
        "fold" => FoldAction::Fold,
        "unfold" => FoldAction::Unfold,
        "fold_all" => FoldAction::FoldAll,
        "unfold_all" => FoldAction::UnfoldAll,
        "level" => match args.get("level").and_then(Value::as_u64) {
            Some(level) => FoldAction::Level(usize::try_from(level).unwrap_or(usize::MAX)),
            None => return Err(ToolError::InvalidArgs("level: the level is missing".into())),
        },
        other => return fail(format!("{other}: no such action (fold, unfold, fold_all, unfold_all, level)")),
    };
    // `line` and `column` say which line to fold or unfold at; the caret is not moved (a caret in a hidden line would open the fold).
    let line = match (args.get("line"), args.get("column")) {
        (None, None) => doc.editor().buffer().line_of(doc.editor().primary().head()),
        (Some(_), Some(_)) => {
            let at =
                offset_from(doc.editor().buffer(), args.get("line").and_then(Value::as_u64), args.get("column").and_then(Value::as_u64), "position")?;
            doc.editor().buffer().line_of(at)
        }
        _ => return Err(ToolError::InvalidArgs("line and column go together: give both, or neither for the caret's line".into())),
    };
    // Opening everything needs no analysis (and works on a text too large to have one).
    let (ranges, truncated) = if action == FoldAction::UnfoldAll {
        (Vec::new(), false)
    } else {
        let analysis = analyze_guarded_as(doc.language(), &doc.editor().text(), 0);
        if analysis.skipped.is_some() {
            return fail("the text is too large to analyse, or the analysis failed: nothing was folded");
        }
        (analysis.folds, analysis.folds_truncated)
    };
    let changed = xmlcraft_engine::folding::apply_at(doc.editor_mut(), &ranges, action, line);
    let buffer = doc.editor().buffer();
    let folded: Vec<Value> = doc
        .editor()
        .folds()
        .iter()
        .map(|f| {
            let (first, last) = (buffer.line_of(f.hidden.start), buffer.line_of(f.hidden.end));
            json!({ "first_line": first + 1, "last_line": last + 1 })
        })
        .collect();
    json_result(json!({
        "changed": changed, "folded": folded, "visible_lines": doc.editor().visible_rows(), "truncated": truncated,
        "carets": carets_json(doc), "document": describe(doc),
    }))
}

/// The most characters of a bookmarked line that are shown with it.
const BOOKMARK_TEXT_CHARS: usize = 200;

fn doc_bookmarks(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let action = text_arg(args, "action").unwrap_or("list");
    let editor = doc.editor_mut();
    let caret_line = editor.buffer().line_of(editor.primary().head());
    // `line` (from 1) for the actions that take one.
    let line = match args.get("line") {
        None => None,
        Some(value) => {
            let given = value.as_u64().filter(|&n| n >= 1).and_then(|n| usize::try_from(n - 1).ok());
            match given {
                Some(line) if line < editor.buffer().line_count() => Some(line),
                _ => return Err(ToolError::InvalidArgs(format!("line: the document has {} lines, counted from 1", editor.buffer().line_count()))),
            }
        }
    };
    let full = || ToolError::Failed(format!("a document holds at most {} bookmarks", xmlcraft_editor::MAX_BOOKMARKS));
    let changed = match action {
        "list" => false,
        "toggle" => match line {
            Some(line) if editor.is_bookmarked(line) => editor.remove_bookmark(line),
            Some(line) => editor.add_bookmark(line).map_err(|_| full())?,
            None => {
                editor.toggle_bookmarks_at_carets().map_err(|_| full())?;
                true
            }
        },
        "add" | "remove" => {
            let lines: Vec<usize> = match line {
                Some(line) => vec![line],
                None => editor.carets().iter().map(|c| editor.buffer().line_of(c.head())).collect(),
            };
            let mut changed = false;
            for line in lines {
                changed |= if action == "add" { editor.add_bookmark(line).map_err(|_| full())? } else { editor.remove_bookmark(line) };
            }
            changed
        }
        "next" | "previous" => {
            let found = if action == "next" { editor.next_bookmark(caret_line) } else { editor.previous_bookmark(caret_line) };
            match found {
                Some(found) => {
                    let at = editor.bookmark_offset(found);
                    editor.break_undo_group();
                    editor.set_selection(at, at);
                    true
                }
                None => false,
            }
        }
        "clear" => editor.clear_bookmarks() > 0,
        other => return Err(ToolError::InvalidArgs(format!("{other}: no such action (list, toggle, add, remove, next, previous, clear)"))),
    };
    let buffer = editor.buffer();
    let bookmarks: Vec<Value> = editor
        .bookmarked_lines()
        .into_iter()
        .map(|line| {
            let at = editor.bookmark_offset(line);
            let end = buffer.line_range(line).map_or(at, |r| r.end).min(at.saturating_add(BOOKMARK_TEXT_CHARS * 4));
            let mut end = end;
            while end > at && !buffer.is_boundary(end) {
                end -= 1;
            }
            let text: String = buffer.slice(at..end).unwrap_or_default().chars().take(BOOKMARK_TEXT_CHARS).collect();
            json!({ "line": line + 1, "column": buffer.position(at).col + 1, "text": text })
        })
        .collect();
    json_result(json!({ "changed": changed, "bookmarks": bookmarks, "carets": carets_json(doc), "document": describe(doc) }))
}

fn doc_view(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let view = match args.get("view") {
        None => None,
        Some(value) => match value.as_u64().and_then(|v| u32::try_from(v).ok()).filter(|&v| (v as usize) < xmlcraft_editor::MAX_VIEWS) {
            Some(view) => Some(view),
            None => return Err(ToolError::InvalidArgs(format!("view: a number from 0 to {}", xmlcraft_editor::MAX_VIEWS - 1))),
        },
    };
    let editor = doc.editor_mut();
    match text_arg(args, "action").unwrap_or("list") {
        "list" => {}
        "switch" => {
            let Some(view) = view else { return Err(ToolError::InvalidArgs("view: which view to switch to".into())) };
            if view != editor.view() {
                if !editor.switch_view(view) {
                    return fail(format!("a document has at most {} views (close some)", xmlcraft_editor::MAX_VIEWS));
                }
                editor.break_undo_group();
            }
        }
        "close" => editor.keep_only_view(view.unwrap_or_else(|| editor.view())),
        other => return Err(ToolError::InvalidArgs(format!("{other}: no such action (list, switch, close)"))),
    }
    let buffer = editor.buffer();
    let views: Vec<Value> = editor
        .views()
        .into_iter()
        .map(|key| {
            let carets: Vec<Value> =
                editor.view_selections(key).unwrap_or_default().iter().map(|s| range_json(buffer, &(s.start()..s.end()))).collect();
            let folded: Vec<Value> = editor
                .view_folds(key)
                .unwrap_or_default()
                .iter()
                .map(|f| json!({ "first_line": buffer.line_of(f.hidden.start) + 1, "last_line": buffer.line_of(f.hidden.end) + 1 }))
                .collect();
            json!({ "view": key, "current": key == editor.view(), "carets": carets, "folded": folded })
        })
        .collect();
    json_result(json!({ "views": views, "document": describe(doc) }))
}

fn doc_set_text(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let new = text_arg(args, "text").unwrap_or_default().to_owned();
    let len = doc.editor().buffer().len();
    let changed = doc.editor_mut().apply_edits(&[Edit::replace(0..len, new)]);
    json_result(json!({ "changed": changed, "document": describe(doc) }))
}

fn doc_undo(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let done = if flag(args, "redo") { doc.editor_mut().redo() } else { doc.editor_mut().undo() };
    json_result(json!({ "done": done, "document": describe(doc) }))
}

fn doc_set_encoding(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let label = text_arg(args, "encoding").unwrap_or_default();
    let Some(encoding) = Encoding::from_label(label) else { return fail(format!("{label:?} is not an encoding XmlCraft knows")) };
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let changed = doc.set_encoding(encoding, flag(args, "bom"));
    json_result(json!({ "changed": changed, "document": describe(doc) }))
}

fn doc_save(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    use xmlcraft_platform::files::{self, DiskChange};
    let index = index_of(a, id_arg(args)?)?;
    let own = a.session.document(index).and_then(|d| d.path().map(PathBuf::from));
    let target: PathBuf = match text_arg(args, "path") {
        Some(path) => a.confinement.resolve_write(path)?,
        None => own.clone().ok_or_else(|| ToolError::Failed("the document has no file yet: give a path".into()))?,
    };
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    // The same file by its identity, not by how the path is spelled (a link to it, another route to the same folder).
    let same_file = own.as_deref() == Some(target.as_path())
        || matches!((doc.stamp().and_then(|s| s.file_id), files::stamp_of(&target).ok().and_then(|s| s.file_id)), (Some(a), Some(b)) if a == b);
    if same_file && !doc.can_overwrite_source() {
        return fail(
            "the file had bytes that were not valid in its encoding, and saving over it would replace them for good: save under another path",
        );
    }
    // What the file looked like when it was found unchanged: it must still be that file when the new bytes take its place.
    let mut expected = None;
    if same_file
        && !flag(args, "force")
        && let Some(stamp) = doc.stamp()
    {
        match files::changed_on_disk(&target, stamp) {
            DiskChange::Unchanged | DiskChange::Touched(_) => expected = Some(*stamp),
            DiskChange::Modified => {
                return fail(format!(
                    "{} changed on disk since it was read: reopen it, save under another path, or pass force: true to replace it",
                    target.display()
                ));
            }
            DiskChange::Missing => {
                return fail(format!(
                    "{} is gone (or cannot be read) since it was read: save under another path, or pass force: true to write it again",
                    target.display()
                ));
            }
        }
    }
    let prep = doc.prepare_save_as(&target);
    let now = xmlcraft_resolve::Clock::now(&xmlcraft_platform::network::SystemClock);
    let bytes = match doc.to_bytes_for(&target, now) {
        Ok(bytes) => bytes,
        Err(SaveError::Unmappable(e)) if text_arg(args, "unmappable") == Some("references") => {
            let written = doc.apply_character_references().and_then(|_| doc.to_bytes_for(&target, now));
            match written {
                Ok(bytes) => bytes,
                Err(_) => {
                    doc.undo_save_as(prep);
                    return Err(unmappable_error(doc, e));
                }
            }
        }
        Err(SaveError::Unmappable(e)) => {
            doc.undo_save_as(prep);
            return Err(unmappable_error(doc, e));
        }
        Err(SaveError::Lossy) => {
            doc.undo_save_as(prep);
            return fail("the document cannot be saved over its file");
        }
        Err(SaveError::Invalid(why)) => {
            doc.undo_save_as(prep);
            return fail(why);
        }
    };
    let outcome = match &expected {
        Some(stamp) => files::write_file_if_unchanged_since(&target, &bytes, stamp),
        None => files::write_file(&target, &bytes).map_err(files::UnlessChanged::Io),
    };
    let written = match outcome {
        Ok(written) => written,
        Err(e) => {
            doc.undo_save_as(prep);
            return Err(ToolError::Failed(format!("{}: {e}", target.display())));
        }
    };
    // Written but its folder not flushed is a save (the bytes are in place) with a warning, never a failure.
    doc.mark_saved_bytes(target.clone(), Some(written.stamp), Some(&bytes));
    let described = describe(doc);
    a.session.remember_recent(target.clone());
    let mut result = json!({ "saved": target.display().to_string(), "bytes": bytes.len(), "document": described });
    if let (Some(warning), Some(object)) = (written.not_flushed, result.as_object_mut()) {
        object.insert("warning".to_owned(), Value::String(warning));
    }
    json_result(result)
}

fn unmappable_error(doc: &Document, e: xmlcraft_text::encoding::EncodeError) -> ToolError {
    let line = doc.editor().buffer().line_of(e.offset) + 1;
    ToolError::Failed(format!(
        "the character U+{:04X} on line {line} cannot be written in {}: change the encoding (doc_set_encoding) or pass unmappable: \"references\" \
         (a character reference is only possible in text and attribute values)",
        u32::from(e.ch),
        doc.encoding().encoding.name()
    ))
}

fn doc_close(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = index_of(a, id_arg(args)?)?;
    let dirty = a.session.document(index).is_some_and(Document::is_dirty);
    if dirty && !flag(args, "discard") {
        return fail("the document has unsaved changes: save it (doc_save) or pass discard: true");
    }
    let closed = a.session.close(index);
    json_result(json!({ "closed": closed.is_some(), "discarded_changes": dirty }))
}

// --- find and replace --------------------------------------------------------------------------------------------------------

/// The most characters of a match `doc_find` reports as its text.
const MATCH_TEXT_CHARS: usize = 200;

fn matcher_of(args: &Value) -> Result<Matcher> {
    let query = Query {
        pattern: text_arg(args, "pattern").unwrap_or_default().to_owned(),
        regex: flag(args, "regex"),
        case_sensitive: args.get("case_sensitive").and_then(Value::as_bool).unwrap_or(true),
        whole_word: flag(args, "whole_word"),
    };
    Matcher::new(&query).map_err(|e| ToolError::InvalidArgs(e.to_string()))
}

fn doc_find(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let mut matcher = matcher_of(args)?;
    if let Some(scope) = search_scope(a, args)? {
        matcher = matcher.kept_within(scope);
    }
    let source = source(a, args)?;
    let limit = args.get("limit").and_then(Value::as_u64).map_or(1000, |l| usize::try_from(l).unwrap_or(MAX_MATCHES)).min(MAX_MATCHES);
    let (found, more) = matcher.find_all(&source.text, 0..source.text.len(), limit);
    let buffer = Buffer::from_text(&source.text);
    let matches: Vec<Value> = found
        .iter()
        .map(|range| {
            let (line, column) = position_json(&buffer, range.start);
            let (end_line, end_column) = position_json(&buffer, range.end);
            let whole = source.text.get(range.clone()).unwrap_or_default();
            let text: String = whole.chars().take(MATCH_TEXT_CHARS).collect();
            // `start` and `end` are the whole match; `text` is cut for a match longer than MATCH_TEXT_CHARS.
            let truncated = text.len() < whole.len();
            json!({
                "line": line, "column": column, "end_line": end_line, "end_column": end_column,
                "start": range.start, "end": range.end, "text": text, "text_truncated": truncated,
            })
        })
        .collect();
    json_result(json!({ "matches": matches, "count": matches.len(), "more": more, "lossy": source.lossy }))
}

fn doc_replace(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let mut matcher = matcher_of(args)?;
    if let Some(scope) = search_scope(a, args)? {
        matcher = matcher.kept_within(scope);
    }
    let index = index_of(a, id_arg(args)?)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    let replacement = text_arg(args, "replacement").unwrap_or_default();
    let count = doc
        .editor_mut()
        .replace_all(&matcher, replacement, false)
        .map_err(|refused| ToolError::Failed(format!("{refused}: nothing was replaced")))?;
    json_result(json!({ "replaced": count, "document": describe(doc) }))
}

// --- XML ---------------------------------------------------------------------------------------------------------------------

fn xml_wellformed(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let source = source(a, args)?;
    let analysis = analysis_of(&source)?;
    let buffer = Buffer::from_text(&source.text);
    let problems: Vec<Value> = analysis.diagnostics.iter().take(MAX_PROBLEMS).map(|d| problem_json(&buffer, d)).collect();
    json_result(json!({
        "well_formed": analysis.is_well_formed(),
        "language": source.language.name(),
        // An XML text over 32 MiB is read without a syntax tree: nothing in it is checked against a DTD or a schema.
        "large": analysis.large,
        "errors": analysis.error_count(),
        "warnings": analysis.warning_count(),
        "problems": problems,
        "truncated": analysis.diagnostics.len() > MAX_PROBLEMS,
        "lossy": source.lossy,
    }))
}

fn range_json(buffer: &Buffer, range: &std::ops::Range<usize>) -> Value {
    let (line, column) = position_json(buffer, range.start);
    let (end_line, end_column) = position_json(buffer, range.end);
    json!({ "line": line, "column": column, "end_line": end_line, "end_column": end_column, "start": range.start, "end": range.end })
}

fn xml_matching_tag(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let source = source(a, args)?;
    let buffer = Buffer::from_text(&source.text);
    let offset = position_arg(&source.text, &buffer, args)?;
    let analysis = analysis_of(&source)?;
    let found = analysis.matching_tag(offset).map(|m| {
        json!({
            "tag": range_json(&buffer, &m.tag),
            "name": range_json(&buffer, &m.name),
            "partner": range_json(&buffer, &m.partner),
            "partner_name": range_json(&buffer, &m.partner_name),
            "jump_to": range_json(&buffer, &(m.jump_target(offset)..m.jump_target(offset))),
        })
    });
    json_result(json!({ "match": found, "lossy": source.lossy }))
}

/// The name `xml_outline` gives a kind of item.
fn kind_name(kind: xmlcraft_engine::analysis::OutlineKind) -> &'static str {
    use xmlcraft_engine::analysis::OutlineKind as K;
    match kind {
        K::Element => "element",
        K::Leaf => "leaf",
        K::Empty => "empty",
        K::Object => "object",
        K::Array => "array",
        K::String => "string",
        K::Number => "number",
        K::Boolean => "boolean",
        K::Null => "null",
    }
}

fn xml_outline(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let source = source(a, args)?;
    let analysis = analysis_of(&source)?;
    let buffer = Buffer::from_text(&source.text);
    let items: Vec<Value> = analysis
        .outline
        .iter()
        .take(MAX_OUTLINE)
        .map(|item| {
            let (line, column) = position_json(&buffer, item.name_range.start);
            let (end_line, end_column) = position_json(&buffer, item.range.end);
            json!({
                "depth": item.depth, "name": item.name, "label": item.label,
                "line": line, "column": column, "end_line": end_line, "end_column": end_column,
                "start": item.range.start, "end": item.range.end,
                "kind": kind_name(item.kind), "children": item.children, "preview": item.preview,
            })
        })
        .collect();
    json_result(json!({
        "items": items,
        "count": analysis.outline.len(),
        "truncated": analysis.outline.len() > MAX_OUTLINE || analysis.outline_truncated,
        "well_formed": analysis.is_well_formed(),
    }))
}

fn json_sort_keys(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let source = source(a, args)?;
    let buffer = Buffer::from_text(&source.text);
    let caret = match (args.get("line"), args.get("column")) {
        (None, None) => None,
        (Some(_), Some(_)) => {
            Some(offset_from(&buffer, args.get("line").and_then(Value::as_u64), args.get("column").and_then(Value::as_u64), "position")?)
        }
        _ => return Err(ToolError::InvalidArgs("line and column go together: give both, or neither for the objects at the top".into())),
    };
    let order = match text_arg(args, "order") {
        None | Some("code_point") => KeyOrder::CodePoint,
        Some("natural") => KeyOrder::Natural,
        Some("ignore_case") => KeyOrder::IgnoreCase,
        Some(_) => return Err(ToolError::InvalidArgs("order is code_point, natural or ignore_case".into())),
    };
    let edits = source.language.sort_keys(&source.text, caret, flag(args, "recursive"), order).map_err(|error| match error {
        FormatError::NotWellFormed { message, offset } => {
            let (line, column) = position_json(&buffer, offset);
            ToolError::Failed(format!("the document has a syntax error, so its keys are not sorted (line {line}, column {column}: {message})"))
        }
        FormatError::Refused { message } => ToolError::Failed(format!("{message}: nothing was changed")),
    })?;
    match source.id {
        Some(id) => {
            let index = index_of(a, id)?;
            let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
            let changed = !edits.is_empty() && doc.editor_mut().apply_edits(&edits);
            json_result(json!({ "changed": changed, "document": describe(doc) }))
        }
        None => {
            let sorted = xmlcraft_format::apply(&source.text, &edits);
            if sorted.len() > MAX_TEXT_BYTES {
                return fail(format!(
                    "the result is {} bytes; at most {MAX_TEXT_BYTES} are returned at once (open the file and save it instead)",
                    sorted.len()
                ));
            }
            json_result(json!({ "changed": !edits.is_empty(), "text": sorted, "lossy": source.lossy }))
        }
    }
}

fn xml_format(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let source = source(a, args)?;
    let minify = flag(args, "minify");
    // The text's own style: its indentation and its line ending (an open document knows them; for a file or text they are read from it).
    let mut options = match source.id.and_then(|id| a.session.position_of(id)).and_then(|i| a.session.document(i)) {
        Some(doc) => doc.format_options(),
        None => Document::from_bytes(0, None, source.text.as_bytes(), None).map(|doc| doc.format_options()).unwrap_or_default(),
    };
    if flag(args, "tabs") {
        options.indent = Indent::Tab;
    } else if let Some(n) = args.get("indent").and_then(Value::as_u64) {
        options.indent = Indent::Spaces(usize::try_from(n).unwrap_or(usize::MAX));
    }
    options.blank_lines = match text_arg(args, "blank_lines") {
        Some("remove") => BlankLines::Remove,
        _ => BlankLines::Keep,
    };
    options.indent_sequences = match text_arg(args, "indent_sequences") {
        Some("indent") => IndentSequences::Indent,
        Some("flush") => IndentSequences::Flush,
        _ => IndentSequences::Keep,
    };
    let edits = source.language.format(&source.text, &options, minify).map_err(|error| match error {
        FormatError::NotWellFormed { message, offset } => {
            let (line, column) = position_json(&Buffer::from_text(&source.text), offset);
            ToolError::Failed(format!("the document is not well-formed, so it is left as it is (line {line}, column {column}: {message})"))
        }
        FormatError::Refused { message } => ToolError::Failed(format!("{message}: nothing was changed")),
    })?;
    match source.id {
        Some(id) => {
            let index = index_of(a, id)?;
            let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
            let changed = !edits.is_empty() && doc.editor_mut().apply_edits(&edits);
            json_result(json!({ "changed": changed, "edits": edits.len(), "document": describe(doc) }))
        }
        None => {
            let formatted = xmlcraft_format::apply(&source.text, &edits);
            if formatted.len() > MAX_TEXT_BYTES {
                return fail(format!(
                    "the result is {} bytes; at most {MAX_TEXT_BYTES} are returned at once (open the file and save it instead)",
                    formatted.len()
                ));
            }
            json_result(json!({ "changed": !edits.is_empty(), "edits": edits.len(), "text": formatted, "lossy": source.lossy }))
        }
    }
}
