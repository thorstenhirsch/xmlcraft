//! The language of a document: what the editor stack reads it as.
//!
//! XML (with its schema languages) is the first; the data formats follow it one by one. The language comes from the document's name,
//! so Save As under another extension changes how the text is coloured, outlined and checked.

use xmlcraft_format::{Edit, FormatError, FormatOptions};
use xmlcraft_json_syntax::Dialect;

/// How a JSON document is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JsonFlavor {
    /// Strict JSON (RFC 8259).
    Json,
    /// JSON with comments and trailing commas (`.jsonc`, and the configuration files that editors read this way).
    Jsonc,
    Json5,
    /// One JSON value per line (`.jsonl`, `.ndjson`).
    Lines,
}

impl JsonFlavor {
    /// The dialect each line (or the whole text) is read with.
    pub fn dialect(self) -> Dialect {
        match self {
            JsonFlavor::Json | JsonFlavor::Lines => Dialect::Json,
            JsonFlavor::Jsonc => Dialect::Jsonc,
            JsonFlavor::Json5 => Dialect::Json5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Xml,
    Json(JsonFlavor),
    /// A BSON file: shown and edited as its MongoDB Extended JSON text, saved as the bytes that text stands for.
    Bson,
    Yaml,
    /// HTML5 (`.html`, `.htm`): read with the rules of HTML (void elements, end tags that may be left out), not those of XML.
    Html,
    /// XQuery (`.xq`, `.xquery`, `.xqy`, `.xqm`, `.xql`): a query, read by the XQuery parser for its problems and outline, and run in
    /// the Query tool.
    XQuery,
    /// A DTD file on its own (`.dtd`, and the modules and entity sets `.mod` and `.ent`): read as an external subset, its declarations,
    /// parameter entities and conditional sections, not as an XML document.
    Dtd,
    /// A RELAX NG schema in the compact syntax (`.rnc`): no XML, checked as a schema.
    RelaxNgCompact,
}

/// File names (lower case) that are JSON with comments although they end in `.json`: the configuration files editors read that way.
const JSONC_NAMES: &[&str] = &[
    "jsconfig.json",
    "devcontainer.json",
    "settings.json",
    "launch.json",
    "tasks.json",
    "extensions.json",
    ".eslintrc.json",
    ".eslintrc",
    ".babelrc",
];

/// Why JSON Lines are not pretty-printed.
const PRETTY_PRINT_LINES: &str = "JSON Lines have one value on each line, so they are not indented (minify keeps them as they are)";

/// Why YAML is not minified.
const YAML_MINIFY: &str = "YAML cannot be minified: its white space is its structure (Format re-indents it)";

impl Language {
    /// The language of a document called `name` (anything that is not recognised is XML, as before).
    pub fn of_name(name: &str) -> Language {
        let file = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
        if JSONC_NAMES.contains(&file.as_str()) || (file.starts_with("tsconfig.") && file.ends_with(".json")) {
            return Language::Json(JsonFlavor::Jsonc);
        }
        match file.rsplit_once('.').map(|(_, ext)| ext) {
            Some("json" | "geojson" | "webmanifest" | "har" | "ipynb" | "jsonld" | "map" | "avsc") => Language::Json(JsonFlavor::Json),
            Some("jsonc") => Language::Json(JsonFlavor::Jsonc),
            Some("json5") => Language::Json(JsonFlavor::Json5),
            // (An Avro file is shown as JSON Lines: see `Document::from_bytes`.)
            Some("jsonl" | "ndjson" | "avro") => Language::Json(JsonFlavor::Lines),
            Some("bson") => Language::Bson,
            Some("yaml" | "yml") => Language::Yaml,
            Some("html" | "htm") => Language::Html,
            Some("xq" | "xquery" | "xqy" | "xqm" | "xql") => Language::XQuery,
            Some("dtd" | "ent" | "mod") => Language::Dtd,
            Some("rnc") => Language::RelaxNgCompact,
            _ => Language::Xml,
        }
    }

    /// The edits that pretty-print `text` (or, with `minify`, strip its white space), in the way of this language. Only white space
    /// between tokens changes. JSON Lines are not indented (a value per line is the format): they can only be minified.
    pub fn format(self, text: &str, options: &FormatOptions, minify: bool) -> Result<Vec<Edit>, FormatError> {
        match self {
            Language::Xml if minify => xmlcraft_format::minify(text),
            Language::Xml => xmlcraft_format::pretty_print_settled(text, options),
            Language::Json(JsonFlavor::Lines) if minify => xmlcraft_format::json::minify_lines(text, Dialect::Json),
            Language::Json(JsonFlavor::Lines) => Err(FormatError::Refused { message: PRETTY_PRINT_LINES.to_owned() }),
            Language::Json(flavor) if minify => xmlcraft_format::json::minify(text, flavor.dialect()),
            Language::Json(flavor) => xmlcraft_format::json::pretty_print(text, flavor.dialect(), options),
            // A BSON file's text is one indented document, or one document to a line: formatted as the one it is.
            Language::Bson => match xmlcraft_bson::layout_of_text(text) {
                xmlcraft_bson::Layout::Lines => Language::Json(JsonFlavor::Lines).format(text, options, minify),
                xmlcraft_bson::Layout::Single => Language::Json(JsonFlavor::Json).format(text, options, minify),
            },
            Language::Yaml if minify => Err(FormatError::Refused { message: YAML_MINIFY.to_owned() }),
            Language::Yaml => xmlcraft_format::yaml::pretty_print(text, options),
            Language::Html if minify => Err(FormatError::Refused { message: "HTML is not minified".to_owned() }),
            Language::Html => xmlcraft_format::html::pretty_print_settled(text, options),
            Language::XQuery | Language::Dtd | Language::RelaxNgCompact => {
                Err(FormatError::Refused { message: self.not_formatted().unwrap_or("this language is not reformatted").to_owned() })
            }
        }
    }

    /// The edits that sort the keys of the object or mapping at `caret` (every one under it too when `recursive`; with the caret in none,
    /// those at the top), as `xmlcraft_format::sort` does it: JSON, JSONC, JSON5, JSON Lines and YAML. A BSON file's keys keep their
    /// order (it can mean something there: `{"$numberLong": …}` and the first key of a command), and markup has no keys.
    pub fn sort_keys(
        self,
        text: &str,
        caret: Option<usize>,
        recursive: bool,
        order: xmlcraft_format::sort::KeyOrder,
    ) -> Result<Vec<Edit>, FormatError> {
        use xmlcraft_format::sort::{SortSyntax, sort_keys};
        let syntax = match self {
            Language::Json(JsonFlavor::Lines) => SortSyntax::JsonLines(JsonFlavor::Lines.dialect()),
            Language::Json(flavor) => SortSyntax::Json(flavor.dialect()),
            Language::Yaml => SortSyntax::Yaml,
            Language::Bson => {
                return Err(FormatError::Refused { message: "the keys of a BSON document are not sorted: their order can matter there".to_owned() });
            }
            Language::Xml | Language::Html | Language::XQuery | Language::Dtd | Language::RelaxNgCompact => {
                return Err(FormatError::Refused { message: "keys are sorted in JSON and YAML documents".to_owned() });
            }
        };
        sort_keys(text, syntax, caret, recursive, order)
    }

    /// Why a document of this language is never pretty-printed, or `None` when it can be (a BSON file or JSON Lines may still refuse
    /// by what its text is; YAML is re-indented, not minified).
    pub fn not_formatted(self) -> Option<&'static str> {
        match self {
            Language::XQuery => Some("XQuery is not reformatted yet"),
            Language::Dtd => Some("A DTD is not reformatted yet"),
            Language::RelaxNgCompact => Some("The RELAX NG compact syntax is not reformatted yet"),
            Language::Json(JsonFlavor::Lines) => Some(PRETTY_PRINT_LINES),
            Language::Xml | Language::Html | Language::Json(_) | Language::Bson | Language::Yaml => None,
        }
    }

    pub fn is_xml(self) -> bool {
        self == Language::Xml
    }

    pub fn is_json(self) -> bool {
        matches!(self, Language::Json(_))
    }

    /// JSON in a form (a BSON file is shown as Extended JSON): coloured, folded and typed in as JSON.
    pub fn is_json_like(self) -> bool {
        matches!(self, Language::Json(_) | Language::Bson)
    }

    pub fn is_bson(self) -> bool {
        self == Language::Bson
    }

    pub fn is_yaml(self) -> bool {
        self == Language::Yaml
    }

    pub fn is_html(self) -> bool {
        self == Language::Html
    }

    pub fn is_xquery(self) -> bool {
        self == Language::XQuery
    }

    /// A DTD file on its own (not the DTD inside a document's DOCTYPE, which is part of an XML document).
    pub fn is_dtd(self) -> bool {
        self == Language::Dtd
    }

    /// A RELAX NG schema in the compact syntax.
    pub fn is_relax_ng_compact(self) -> bool {
        self == Language::RelaxNgCompact
    }

    /// Whether "well-formed" is the word for a text of this language with no syntax errors. It is XML's (XML 1.0 §2.1): JSON, YAML, a
    /// DTD file, HTML and XQuery have syntax errors, or none.
    pub fn says_well_formed(self) -> bool {
        self == Language::Xml
    }

    /// A data language (JSON, YAML or BSON): read into a value tree, with no markup, tags or schema hints.
    pub fn is_data(self) -> bool {
        matches!(self, Language::Json(_) | Language::Bson | Language::Yaml)
    }

    /// The name used in the tools' answers.
    pub fn name(self) -> &'static str {
        match self {
            Language::Xml => "xml",
            Language::Json(JsonFlavor::Json) => "json",
            Language::Json(JsonFlavor::Jsonc) => "jsonc",
            Language::Json(JsonFlavor::Json5) => "json5",
            Language::Json(JsonFlavor::Lines) => "jsonl",
            Language::Bson => "bson",
            Language::Yaml => "yaml",
            Language::Html => "html",
            Language::XQuery => "xquery",
            Language::Dtd => "dtd",
            Language::RelaxNgCompact => "rnc",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_that_is_never_formatted_says_why_and_formatting_refuses_with_that() {
        let options = FormatOptions::default();
        assert!(matches!(Language::Html.format("<p>x</p>", &options, true), Err(FormatError::Refused { .. })));
        for (language, text) in [(Language::XQuery, "1"), (Language::Json(JsonFlavor::Lines), "{\"a\":1}\n")] {
            let why = language.not_formatted().unwrap_or_else(|| panic!("{language:?} says why"));
            assert!(matches!(language.format(text, &options, false), Err(FormatError::Refused { message }) if message == why), "{language:?}");
        }
        for language in [Language::Xml, Language::Json(JsonFlavor::Json), Language::Json(JsonFlavor::Jsonc), Language::Bson, Language::Yaml] {
            assert_eq!(language.not_formatted(), None, "{language:?}");
        }
    }

    #[test]
    fn yaml_is_re_indented_and_never_minified() {
        let options = FormatOptions::default();
        let edits = Language::Yaml.format("a:\n    b: 1   \n", &options, false).expect("formats");
        assert_eq!(xmlcraft_format::apply("a:\n    b: 1   \n", &edits), "a:\n  b: 1\n");
        assert!(matches!(Language::Yaml.format("a: 1\n", &options, true), Err(FormatError::Refused { .. })));
        assert!(matches!(Language::Yaml.format("a: [1\n", &options, false), Err(FormatError::NotWellFormed { .. })));
    }

    #[test]
    fn the_name_of_a_document_says_what_it_is() {
        let of = Language::of_name;
        assert_eq!(of("a.json"), Language::Json(JsonFlavor::Json));
        assert_eq!(of("A.GeoJSON"), Language::Json(JsonFlavor::Json));
        assert_eq!(of("/x/y/a.jsonc"), Language::Json(JsonFlavor::Jsonc));
        assert_eq!(of("C:\\x\\tsconfig.json"), Language::Json(JsonFlavor::Jsonc));
        assert_eq!(of("/p/.vscode/settings.json"), Language::Json(JsonFlavor::Jsonc));
        assert_eq!(of("tsconfig.app.json"), Language::Json(JsonFlavor::Jsonc));
        assert_eq!(of("a.json5"), Language::Json(JsonFlavor::Json5));
        assert_eq!(of("log.NDJSON"), Language::Json(JsonFlavor::Lines));
        assert_eq!(of("a.jsonl"), Language::Json(JsonFlavor::Lines));
        assert_eq!((of("a.yaml"), of("B.YML"), of("/x/docker-compose.yml")), (Language::Yaml, Language::Yaml, Language::Yaml));
        assert_eq!(of("a.yaml.xml"), Language::Xml);
        assert_eq!((of("a.dtd"), of("/x/DocBook.MOD"), of("isolat1.ent")), (Language::Dtd, Language::Dtd, Language::Dtd));
        assert_eq!(of("a.dtd.xml"), Language::Xml);
        assert_eq!((of("a.RNC"), of("a.rng")), (Language::RelaxNgCompact, Language::Xml), "the XML syntax of RELAX NG is XML");
        for xml in ["a.xml", "a.xsd", "Untitled-1", "", "json", ".json.bak", "a.json.xml", "dir.json/a"] {
            assert_eq!(of(xml), Language::Xml, "{xml:?}");
        }
    }
}
