//! What Insert Snippet offers: a small library of our own for each kind of document, and the user's own, read from a file.
//!
//! The bodies are what `xmlcraft_editor::parse_snippet` reads (`$1`, `${2:what}`, `$0`, `${selection}`). The text is original: nothing
//! is taken from another product.

use xmlcraft_json_syntax::{Data, Dialect, Options, Value, parse};

use crate::doc_kind::DocKind;

/// The most bytes of a snippet file that are read, snippets in it, and bytes of one body.
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_OWN: usize = 500;
const MAX_BODY: usize = 16 * 1024;
/// How much of a document is looked at to see what it is.
const HEAD_BYTES: usize = 64 * 1024;

const XSD_NAMESPACE: &str = "http://www.w3.org/2001/XMLSchema";
const XSLT_NAMESPACE: &str = "http://www.w3.org/1999/XSL/Transform";
const SCHEMATRON_NAMESPACE: &str = "http://purl.oclc.org/dsdl/schematron";

/// What a document is, as far as snippets go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Xml,
    Xsd,
    Xslt,
    Schematron,
    Dtd,
    Json,
    Yaml,
    Html,
    XQuery,
    RelaxNgCompact,
}

/// Every scope, in the order it is named.
pub const SCOPES: &[Scope] = &[
    Scope::Xml,
    Scope::Xsd,
    Scope::Xslt,
    Scope::Schematron,
    Scope::Dtd,
    Scope::Json,
    Scope::Yaml,
    Scope::Html,
    Scope::XQuery,
    Scope::RelaxNgCompact,
];

impl Scope {
    /// What a snippet file writes in `for`.
    pub fn name(self) -> &'static str {
        match self {
            Scope::Xml => "xml",
            Scope::Xsd => "xsd",
            Scope::Xslt => "xslt",
            Scope::Schematron => "schematron",
            Scope::Dtd => "dtd",
            Scope::Json => "json",
            Scope::Yaml => "yaml",
            Scope::Html => "html",
            Scope::XQuery => "xquery",
            Scope::RelaxNgCompact => "rnc",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        SCOPES.iter().copied().find(|s| s.name() == name)
    }
}

/// The start of `text`, cut at a character.
fn head(text: &str) -> &str {
    let end = (0..=HEAD_BYTES.min(text.len())).rev().find(|&at| text.is_char_boundary(at)).unwrap_or(0);
    text.get(..end).unwrap_or_default()
}

/// The prefix the document declares for `namespace` (empty: as its default namespace).
fn prefix_of(text: &str, namespace: &str) -> Option<String> {
    let text = head(text);
    text.match_indices(namespace).find_map(|(at, _)| {
        // (The whole value: the namespace of `xsi` starts with that of the schema language.)
        let quote = text.get(..at)?.chars().next_back().filter(|c| matches!(c, '"' | '\''))?;
        if !text.get(at..)?.strip_prefix(namespace)?.starts_with(quote) {
            return None;
        }
        let before = text.get(..at)?.strip_suffix(quote)?.trim_end().strip_suffix('=')?.trim_end();
        let name = before.get(before.rfind(char::is_whitespace)? + 1..)?;
        match name.strip_prefix("xmlns") {
            Some("") => Some(String::new()),
            Some(rest) => rest.strip_prefix(':').map(str::to_owned),
            None => None,
        }
    })
}

/// What the document of `kind` with the text `text` is.
pub fn scope_of(kind: DocKind, text: &str) -> Scope {
    match kind {
        DocKind::Xsd => Scope::Xsd,
        DocKind::Dtd => Scope::Dtd,
        DocKind::Json => Scope::Json,
        DocKind::Yaml => Scope::Yaml,
        DocKind::Html => Scope::Html,
        DocKind::XQuery => Scope::XQuery,
        DocKind::RelaxNgCompact => Scope::RelaxNgCompact,
        DocKind::Xml if crate::xslt_complete::xslt_prefix(head(text)).is_some() => Scope::Xslt,
        DocKind::Xml if prefix_of(text, SCHEMATRON_NAMESPACE).is_some() => Scope::Schematron,
        DocKind::Xml => Scope::Xml,
    }
}

/// A snippet that ships with the app.
struct Builtin {
    scope: Scope,
    title: &'static str,
    body: &'static str,
}

const fn of(scope: Scope, title: &'static str, body: &'static str) -> Builtin {
    Builtin { scope, title, body }
}

const BUILTIN: &[Builtin] = &[
    of(Scope::Xml, "Element", "<${1:name}>${selection}$0</$1>"),
    of(Scope::Xml, "Comment", "<!-- ${selection}$0 -->"),
    of(Scope::Xml, "CDATA section", "<![CDATA[${selection}$0]]>"),
    of(Scope::Xml, "Processing instruction", "<?${1:target} ${2:data}?>$0"),
    of(Scope::Xml, "XML declaration", "<?xml version=\"1.0\" encoding=\"${1:UTF-8}\"?>\n$0"),
    of(Scope::Xml, "DOCTYPE with a DTD file", "<!DOCTYPE ${1:root} SYSTEM \"${2:file.dtd}\">$0"),
    of(Scope::Xml, "XInclude", "<xi:include xmlns:xi=\"http://www.w3.org/2001/XInclude\" href=\"${1:part.xml}\"/>$0"),
    of(Scope::Xsd, "Element", "<xs:element name=\"${1:name}\" type=\"${2:xs:string}\"/>$0"),
    of(
        Scope::Xsd,
        "Element with its own type",
        "<xs:element name=\"${1:name}\">\n\t<xs:complexType>\n\t\t<xs:sequence>\n\t\t\t$0\n\t\t</xs:sequence>\n\t</xs:complexType>\n</xs:element>",
    ),
    of(Scope::Xsd, "Complex type", "<xs:complexType name=\"${1:Name}\">\n\t<xs:sequence>\n\t\t$0\n\t</xs:sequence>\n</xs:complexType>"),
    of(Scope::Xsd, "Choice", "<xs:choice minOccurs=\"${1:1}\" maxOccurs=\"${2:1}\">\n\t${selection}$0\n</xs:choice>"),
    of(Scope::Xsd, "Attribute", "<xs:attribute name=\"${1:name}\" type=\"${2:xs:string}\" use=\"${3:optional}\"/>$0"),
    of(
        Scope::Xsd,
        "List of allowed values",
        "<xs:simpleType name=\"${1:Name}\">\n\t<xs:restriction base=\"${2:xs:string}\">\n\t\t<xs:enumeration value=\"${3:first}\"/>\n\t\t<xs:enumeration value=\"${4:second}\"/>\n\t</xs:restriction>\n</xs:simpleType>$0",
    ),
    of(
        Scope::Xsd,
        "Text that matches a pattern",
        "<xs:simpleType name=\"${1:Code}\">\n\t<xs:restriction base=\"xs:string\">\n\t\t<xs:pattern value=\"${2:[A-Z]{3\\}-[0-9]+}\"/>\n\t</xs:restriction>\n</xs:simpleType>$0",
    ),
    of(Scope::Xsd, "Documentation", "<xs:annotation>\n\t<xs:documentation>${selection}$0</xs:documentation>\n</xs:annotation>"),
    of(Scope::Xslt, "Template for a match", "<xsl:template match=\"${1:node}\">\n\t$0\n</xsl:template>"),
    of(Scope::Xslt, "Named template", "<xsl:template name=\"${1:name}\">\n\t<xsl:param name=\"${2:value}\"/>\n\t$0\n</xsl:template>"),
    of(Scope::Xslt, "For each", "<xsl:for-each select=\"${1:items}\">\n\t${selection}$0\n</xsl:for-each>"),
    of(Scope::Xslt, "If", "<xsl:if test=\"${1:condition}\">\n\t${selection}$0\n</xsl:if>"),
    of(
        Scope::Xslt,
        "Choose",
        "<xsl:choose>\n\t<xsl:when test=\"${1:condition}\">\n\t\t${selection}$0\n\t</xsl:when>\n\t<xsl:otherwise/>\n</xsl:choose>",
    ),
    of(Scope::Xslt, "Value of", "<xsl:value-of select=\"${1:.}\"/>$0"),
    of(Scope::Xslt, "Variable", "<xsl:variable name=\"${1:name}\" select=\"${2:expression}\"/>$0"),
    of(Scope::Xslt, "Apply templates", "<xsl:apply-templates select=\"${1:node()}\"/>$0"),
    of(
        Scope::Xslt,
        "Group by",
        "<xsl:for-each-group select=\"${1:items}\" group-by=\"${2:key}\">\n\t<${3:group} key=\"{current-grouping-key()}\">\n\t\t$0\n\t</$3>\n</xsl:for-each-group>",
    ),
    of(
        Scope::Schematron,
        "Pattern with a rule",
        "<sch:pattern>\n\t<sch:rule context=\"${1:element}\">\n\t\t<sch:assert test=\"${2:test}\">${3:What must hold.}</sch:assert>$0\n\t</sch:rule>\n</sch:pattern>",
    ),
    of(Scope::Schematron, "Rule", "<sch:rule context=\"${1:element}\">\n\t$0\n</sch:rule>"),
    of(Scope::Schematron, "Assert", "<sch:assert test=\"${1:test}\">${2:What must hold.}</sch:assert>$0"),
    of(Scope::Schematron, "Report", "<sch:report test=\"${1:test}\">${2:What was found.}</sch:report>$0"),
    of(Scope::Dtd, "Element", "<!ELEMENT ${1:name} (${2:#PCDATA})>$0"),
    of(Scope::Dtd, "Attribute list", "<!ATTLIST ${1:element}\n\t${2:name} ${3:CDATA} ${4:#IMPLIED}>$0"),
    of(Scope::Dtd, "Entity", "<!ENTITY ${1:name} \"${2:value}\">$0"),
    of(Scope::Json, "Member", "\"${1:name}\": ${2:\"value\"}$0"),
    of(
        Scope::Json,
        "JSON Schema: object",
        "{\n\t\"type\": \"object\",\n\t\"properties\": {\n\t\t\"${1:name}\": { \"type\": \"${2:string}\" }\n\t},\n\t\"required\": [\"$1\"]\n}$0",
    ),
    of(
        Scope::Json,
        "JSON Schema: start of a schema",
        "{\n\t\"\\$schema\": \"https://json-schema.org/draft/2020-12/schema\",\n\t\"title\": \"${1:Title}\",\n\t\"type\": \"${2:object}\",\n\t\"properties\": {\n\t\t$0\n\t}\n}",
    ),
    of(Scope::Json, "JSON Schema: reference", "{ \"\\$ref\": \"#/\\$defs/${1:name}\" }$0"),
    of(Scope::Json, "List of allowed values", "{ \"enum\": [\"${1:first}\", \"${2:second}\"] }$0"),
    of(Scope::Yaml, "Key with a list", "${1:key}:\n  - ${2:item}$0"),
    of(Scope::Yaml, "Block of text", "${1:key}: |\n  ${selection}$0"),
    of(Scope::Yaml, "Anchor and alias", "${1:base}: &${2:name}\n  $0\n${3:other}:\n  <<: *$2"),
    of(
        Scope::Yaml,
        "OpenAPI: operation",
        "${1:/items}:\n  ${2:get}:\n    summary: ${3:What it does}\n    responses:\n      '200':\n        description: ${4:OK}$0",
    ),
    of(
        Scope::Html,
        "Page",
        "<!DOCTYPE html>\n<html lang=\"${1:en}\">\n\t<head>\n\t\t<meta charset=\"utf-8\">\n\t\t<title>${2:Title}</title>\n\t</head>\n\t<body>\n\t\t$0\n\t</body>\n</html>\n",
    ),
    of(Scope::Html, "Element", "<${1:div}>${selection}$0</$1>"),
    of(Scope::Html, "Link", "<a href=\"${1:address}\">${selection}$0</a>"),
    of(Scope::Html, "Image", "<img src=\"${1:picture.png}\" alt=\"${2:What it shows}\">$0"),
    of(
        Scope::Html,
        "Table",
        "<table>\n\t<thead>\n\t\t<tr><th>${1:Column}</th></tr>\n\t</thead>\n\t<tbody>\n\t\t<tr><td>$0</td></tr>\n\t</tbody>\n</table>",
    ),
    of(Scope::XQuery, "FLWOR", "for $${1:item} in ${2:items}\nwhere ${3:condition}\nreturn $0"),
    of(Scope::XQuery, "Function", "declare function local:${1:name}($${2:value} as ${3:item()*}) as ${4:item()*} {\n\t$0\n};"),
    of(Scope::XQuery, "Element with content", "<${1:name}>{ ${selection}$0 }</$1>"),
    of(Scope::RelaxNgCompact, "Element", "element ${1:name} { ${2:text} }$0"),
    of(Scope::RelaxNgCompact, "Attribute", "attribute ${1:name} { ${2:text} }$0"),
    of(Scope::RelaxNgCompact, "Named pattern", "${1:name} =\n\t$0"),
];

/// The snippets of [`Scope::Xml`] that the other kinds of XML document have too.
const GENERAL: &[&str] = &["Comment", "CDATA section"];

/// A snippet that can be put into the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub title: String,
    pub body: String,
    /// The user wrote it.
    pub own: bool,
}

/// A snippet of the user's file, and the documents it is for (none named: all).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnSnippet {
    pub title: String,
    pub body: String,
    pub scopes: Vec<Scope>,
}

/// The snippets for a document of `scope` with the text `text`: the user's first. Ours are written with the prefix the document uses.
pub fn snippets_for(scope: Scope, text: &str, own: &[OwnSnippet]) -> Vec<Snippet> {
    let mut out: Vec<Snippet> = own
        .iter()
        .filter(|s| s.scopes.is_empty() || s.scopes.contains(&scope))
        .map(|s| Snippet { title: s.title.clone(), body: s.body.clone(), own: true })
        .collect();
    let rewritten = match scope {
        Scope::Xsd => Some(("xs:", prefix_of(text, XSD_NAMESPACE))),
        Scope::Xslt => Some(("xsl:", prefix_of(text, XSLT_NAMESPACE))),
        Scope::Schematron => Some(("sch:", prefix_of(text, SCHEMATRON_NAMESPACE))),
        _ => None,
    };
    // A schema or a stylesheet is XML too: what wraps or comments a selection is offered in it, after its own.
    let of_xml = matches!(scope, Scope::Xsd | Scope::Xslt | Scope::Schematron | Scope::Html);
    let general = BUILTIN.iter().filter(|b| of_xml && b.scope == Scope::Xml && GENERAL.contains(&b.title));
    out.extend(BUILTIN.iter().filter(|b| b.scope == scope).chain(general).map(|b| {
        let body = match &rewritten {
            Some((ours, Some(theirs))) => {
                let theirs = if theirs.is_empty() { String::new() } else { format!("{theirs}:") };
                b.body.replace(ours, &theirs)
            }
            _ => b.body.to_owned(),
        };
        Snippet { title: b.title.to_owned(), body, own: false }
    }));
    out
}

/// What a new snippet file starts with: how to write one, and one to change.
pub const NEW_FILE: &str = r#"// Your snippets for Insert Snippet. In a body, $1 and ${2:what} are stops that Tab moves between, $0 is where the caret ends and
// ${selection} is the selected text. "for" names the documents it is offered in (xml, xsd, xslt, schematron, dtd, json, yaml, html,
// xquery, rnc); leave it out for all of them. Save the file, then open Insert Snippet.
{
  "snippets": [
    {
      "title": "Note with a date",
      "for": ["xml"],
      "body": "<note date=\"${1:2026-01-31}\">${selection}$0</note>"
    }
  ]
}
"#;

fn string_of(value: &Value, name: &str) -> Option<String> {
    match &value.get(name)?.data {
        Data::String(text) => Some(text.clone()),
        _ => None,
    }
}

/// The snippets of the file `text`, and what is wrong with it (comments and trailing commas are read). What can be used is used.
pub fn read_own(text: &str) -> (Vec<OwnSnippet>, Vec<String>) {
    if text.len() > MAX_FILE_BYTES {
        return (Vec::new(), vec!["the snippet file is larger than 1 MB".to_owned()]);
    }
    let read = parse(text, &Options { dialect: Dialect::Json5, ..Options::default() });
    let mut problems: Vec<String> = read.diagnostics.iter().take(3).map(|d| d.message()).collect();
    let list = match read.root.as_ref().map(|r| (&r.data, r.get("snippets").map(|v| &v.data))) {
        Some((Data::Array(items), _)) | Some((_, Some(Data::Array(items)))) => items.as_slice(),
        _ => {
            problems.push("the file holds no list of snippets".to_owned());
            &[]
        }
    };
    let mut own = Vec::new();
    for (i, item) in list.iter().enumerate().take(MAX_OWN) {
        let (Some(title), Some(body)) = (string_of(item, "title"), string_of(item, "body")) else {
            problems.push(format!("snippet {} has no title or no body", i + 1));
            continue;
        };
        if body.len() > MAX_BODY {
            problems.push(format!("the body of {title} is too long"));
            continue;
        }
        let mut scopes = Vec::new();
        if let Some(Data::Array(names)) = item.get("for").map(|v| &v.data) {
            for name in names {
                match &name.data {
                    Data::String(name) if Scope::parse(name).is_some() => scopes.extend(Scope::parse(name)),
                    _ => problems.push(format!("{title} is for a kind of document that is not known")),
                }
            }
            // (Named kinds of which none is known: offered nowhere rather than everywhere.)
            if scopes.is_empty() && !names.is_empty() {
                continue;
            }
        }
        own.push(OwnSnippet { title, body, scopes });
    }
    (own, problems)
}

#[cfg(test)]
mod tests {
    use xmlcraft_editor::{Editor, parse_snippet};

    use super::*;

    #[test]
    fn a_document_is_offered_what_fits_it_with_its_own_prefix() {
        let xsd = "<xsd:schema xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\"/>";
        assert_eq!(scope_of(DocKind::Xsd, xsd), Scope::Xsd);
        let element = &snippets_for(Scope::Xsd, xsd, &[])[0];
        assert_eq!(element.body, "<xsd:element name=\"${1:name}\" type=\"${2:xsd:string}\"/>$0");
        let plain = "<schema xmlns = 'http://www.w3.org/2001/XMLSchema'/>";
        assert!(snippets_for(Scope::Xsd, plain, &[])[0].body.starts_with("<element "), "the default namespace has no prefix");
        let xslt = "<xsl:stylesheet version=\"3.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\"/>";
        assert_eq!(scope_of(DocKind::Xml, xslt), Scope::Xslt);
        let rules = "<sch:schema xmlns:sch=\"http://purl.oclc.org/dsdl/schematron\"/>";
        assert_eq!(scope_of(DocKind::Xml, rules), Scope::Schematron);
        assert_eq!(scope_of(DocKind::Xml, "<a/>"), Scope::Xml);
        let instance = "<a xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"/>";
        assert_eq!(prefix_of(instance, XSD_NAMESPACE), None, "the instance namespace is another one");
        let both = "<xs:schema xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"/>";
        assert_eq!(prefix_of(both, XSD_NAMESPACE).as_deref(), Some("xs"));
    }

    #[test]
    fn a_title_names_one_snippet_and_xml_documents_can_be_commented() {
        for scope in SCOPES {
            let found = snippets_for(*scope, "", &[]);
            let mut titles: Vec<&str> = found.iter().map(|s| s.title.as_str()).collect();
            titles.sort_unstable();
            titles.dedup();
            assert_eq!(titles.len(), found.len(), "{scope:?}");
            if matches!(scope, Scope::Xml | Scope::Xsd | Scope::Xslt | Scope::Schematron | Scope::Html) {
                assert!(titles.contains(&"Comment"), "{scope:?}");
            }
        }
    }

    #[test]
    fn every_built_in_snippet_puts_in_what_it_says_and_every_stop_is_reached() {
        for scope in SCOPES {
            let found = snippets_for(*scope, "", &[]);
            assert!(!found.is_empty(), "{scope:?} has snippets");
            for snippet in &found {
                let mut editor = Editor::new("");
                assert!(editor.insert_snippet(&parse_snippet(&snippet.body)), "{}", snippet.title);
                let text = editor.text();
                assert!(!text.contains("${") && !text.contains("$0"), "{}: {text}", snippet.title);
                let mut steps = 0;
                while editor.next_stop() {
                    steps += 1;
                    assert!(steps < 20, "{}", snippet.title);
                }
            }
        }
    }

    #[test]
    fn what_is_put_in_is_well_formed() {
        let namespaces = format!("xmlns:xs=\"{XSD_NAMESPACE}\" xmlns:xsl=\"{XSLT_NAMESPACE}\" xmlns:sch=\"{SCHEMATRON_NAMESPACE}\"");
        for scope in [Scope::Xml, Scope::Xsd, Scope::Xslt, Scope::Schematron] {
            // (What belongs at the start of a document is left out: it cannot stand inside an element.)
            for snippet in snippets_for(scope, "", &[]).iter().filter(|s| !matches!(s.title.as_str(), "XML declaration" | "DOCTYPE with a DTD file"))
            {
                let mut editor = Editor::new("");
                editor.insert_snippet(&parse_snippet(&snippet.body));
                // (An element whose name is still to be typed gets one.)
                let filled = editor.text().replace("<>", "<a>").replace("</>", "</a>");
                let document = format!("<r {namespaces}>{filled}</r>");
                let parsed = xmlcraft_syntax::parse(&document);
                assert!(parsed.diagnostics().is_empty(), "{scope:?} {}: {:?}\n{document}", snippet.title, parsed.diagnostics());
            }
        }
        for snippet in snippets_for(Scope::Json, "", &[]).iter().filter(|s| s.title != "Member") {
            let mut editor = Editor::new("");
            editor.insert_snippet(&parse_snippet(&snippet.body));
            let read = parse(&editor.text(), &Options::default());
            assert!(read.diagnostics.is_empty(), "{}: {:?}\n{}", snippet.title, read.diagnostics, editor.text());
        }
    }

    #[test]
    fn the_users_file_is_read_and_what_is_wrong_in_it_is_said() {
        let (own, problems) = read_own(NEW_FILE);
        assert_eq!((own.len(), problems.len()), (1, 0), "{problems:?}");
        assert_eq!((own[0].title.as_str(), own[0].scopes.as_slice()), ("Note with a date", [Scope::Xml].as_slice()));
        let listed = snippets_for(Scope::Xml, "", &own);
        assert!(listed[0].own && listed[1..].iter().all(|s| !s.own), "the user's come first");
        assert!(snippets_for(Scope::Json, "", &own).iter().all(|s| !s.own));

        let (own, problems) = read_own(r#"[{"title": "a", "body": "x"}, {"title": "b"}, {"title": "c", "body": "y", "for": ["cobol"]}, 3]"#);
        assert_eq!(own.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["a"], "{problems:?}");
        assert_eq!(problems.len(), 3, "{problems:?}");
        for bad in ["", "{", "3", "{\"snippets\": {}}"] {
            let (own, problems) = read_own(bad);
            assert!(own.is_empty() && !problems.is_empty(), "{bad:?}");
        }
    }
}
