//! The actions the command bar offers for the document being shown, beyond Validate and Format: one table, keyed by what the document
//! is ([`BarKind`]). What it is comes from [`DocKind`] and cheap looks at the text (the XSLT namespace on the root, the WSDL namespace,
//! an OpenAPI description that reads), worked out once the text has stood still ([`crate::business_chip::Settled`]), never per frame.

use xmlcraft_engine::doc_kind::DocKind;

use crate::XmlCraftApp;

/// How much of a large XML document is read to see what it is.
const START_BYTES: usize = 64 * 1024;

/// What the command bar takes a document for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarKind {
    /// An XML document that is none of the kinds below.
    Xml,
    /// An XML document a browser shows: one that names an XSLT stylesheet in its prolog, or an SVG image.
    Rendered,
    /// A DTD.
    Grammar,
    /// A RELAX NG schema in the compact syntax.
    RelaxNg,
    /// An XML Schema.
    Xsd,
    /// An XSLT stylesheet.
    Stylesheet,
    /// A WSDL description.
    Wsdl,
    /// JSON (JSONC, JSON5, JSON Lines, BSON) or YAML.
    Data,
    /// An OpenAPI description, in JSON or YAML.
    OpenApi,
    Html,
    /// An XQuery (`.xq`, `.xquery`, …).
    XQuery,
    /// An electronic invoice (UBL, CII, FatturaPA: XRechnung, Factur-X, Peppol BIS…), or the XML of a PDF document (a hybrid invoice).
    Invoice,
    /// An XBRL 2.1 instance or an Inline XBRL document.
    Xbrl,
}

/// One action of the command bar after the fixed ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KindAction {
    /// A registry command, with the short label the bar gives it (the tooltip names the command and its shortcut).
    Command { id: &'static str, label: &'static str },
    /// The Schema split pill: a menu of these commands.
    SchemaMenu(&'static [&'static str]),
}

const DIAGRAM: KindAction = KindAction::Command { id: "xml.schema_diagram", label: "Diagram" };
const SAMPLE: KindAction = KindAction::Command { id: "xml.generate_sample", label: "Sample XML" };
const CHECK: KindAction = KindAction::Command { id: "xml.check", label: "Check" };
const XPATH: KindAction = KindAction::Command { id: "xml.xpath", label: "XPath" };
const XML_SCHEMA_MENU: KindAction = KindAction::SchemaMenu(&[
    "xml.assign_schema",
    "xml.generate_schema",
    "xml.load_schema",
    "xml.schema_resolution",
    "xml.map_schema",
    "xml.schema_diagram",
]);
const DATA_SCHEMA_MENU: KindAction = KindAction::SchemaMenu(&["xml.assign_schema", "file.generate_schema", "file.generate_sample"]);
const CONVERT: KindAction = KindAction::Command { id: "file.convert", label: "Convert" };
const PREVIEW: KindAction = KindAction::Command { id: "xml.preview", label: "Preview" };

/// The actions for a kind of document, left to right.
pub(crate) fn kind_actions(kind: BarKind) -> &'static [KindAction] {
    match kind {
        BarKind::Xml => &[XML_SCHEMA_MENU, XPATH],
        BarKind::Rendered => &[XML_SCHEMA_MENU, XPATH, PREVIEW],
        BarKind::Grammar => &[SAMPLE, CHECK, CONVERT],
        // (Validate, which every document has, checks it as a schema; there is nothing else to offer yet.)
        BarKind::RelaxNg => &[],
        BarKind::Xsd => &[DIAGRAM, SAMPLE, CHECK, CONVERT],
        BarKind::Stylesheet => &[KindAction::Command { id: "xml.transform", label: "Run" }, XPATH],
        BarKind::Wsdl => &[KindAction::Command { id: "xml.soap", label: "SOAP Request" }],
        BarKind::Data => &[DATA_SCHEMA_MENU, CONVERT],
        BarKind::OpenApi => &[KindAction::Command { id: "xml.openapi", label: "Try Operation" }, DATA_SCHEMA_MENU, CONVERT],
        BarKind::Html => &[PREVIEW],
        BarKind::XQuery => &[KindAction::Command { id: "xml.xquery", label: "Run" }],
        BarKind::Invoice => &[
            KindAction::Command { id: "xml.einvoice", label: "Invoice" },
            KindAction::Command { id: "xml.validate_invoice", label: "Validate invoice" },
        ],
        // (Inline XBRL is a page, and an instance can be seen as a tree.)
        BarKind::Xbrl => &[KindAction::Command { id: "xml.xbrl", label: "Facts" }, PREVIEW],
    }
}

/// What a look at the text found, beyond its [`DocKind`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Traits {
    pub stylesheet: bool,
    pub wsdl: bool,
    pub openapi: bool,
    /// An electronic invoice (`xmlcraft_engine::einvoice::detect_einvoice`).
    pub invoice: bool,
    /// The document is the XML embedded in a PDF.
    pub pdf: bool,
    /// The prolog names an XSLT stylesheet (`xmlcraft_engine::preview::names_stylesheet`).
    pub styled: bool,
    /// The root element is SVG's `svg` (by the analysis's root namespace).
    pub svg: bool,
    /// An XBRL 2.1 instance or an Inline XBRL document that reads (`xmlcraft_engine::xbrl::recognised`).
    pub xbrl: bool,
}

/// What the bar takes a document of `kind` with `traits` for.
pub(crate) fn bar_kind(kind: DocKind, traits: Traits) -> BarKind {
    match kind {
        DocKind::Xml if traits.invoice || traits.pdf => BarKind::Invoice,
        DocKind::Xml | DocKind::Html if traits.xbrl => BarKind::Xbrl,
        DocKind::Xml if traits.stylesheet => BarKind::Stylesheet,
        DocKind::Xml if traits.wsdl => BarKind::Wsdl,
        DocKind::Xml if traits.styled || traits.svg => BarKind::Rendered,
        DocKind::Xml => BarKind::Xml,
        DocKind::Xsd => BarKind::Xsd,
        DocKind::Dtd => BarKind::Grammar,
        DocKind::RelaxNgCompact => BarKind::RelaxNg,
        DocKind::Json | DocKind::Yaml if traits.openapi => BarKind::OpenApi,
        DocKind::Json | DocKind::Yaml => BarKind::Data,
        DocKind::Html => BarKind::Html,
        DocKind::XQuery => BarKind::XQuery,
    }
}

impl XmlCraftApp {
    /// What the command bar takes the document being shown for, if one is.
    pub(crate) fn active_bar_kind(&mut self, ctx: &egui::Context) -> Option<BarKind> {
        let kind = self.active_doc_kind()?;
        let root_namespace = self.active_analysis().and_then(|a| a.root_namespace.clone()).filter(|_| kind == DocKind::Xml);
        let doc = self.session.active_document()?;
        let (id, version, len, language) = (doc.id(), doc.editor().version(), doc.editor().buffer().len(), doc.language());
        let pdf = doc.pdf_embedded_name().is_some();
        let view = self.views.get_mut(&id)?;
        let traits = view.bar_traits.get(ctx, version, || {
            let small = len <= crate::business_chip::MAX_BYTES;
            match kind {
                // (Only the start of the text is read for the XSLT namespace.)
                DocKind::Xml => {
                    // (A large document is not copied after every edit: what is looked for stands at its start.)
                    let buffer = doc.editor().buffer();
                    let text = if small {
                        doc.editor().text()
                    } else {
                        let end = (0..=START_BYTES.min(len)).rev().find(|&at| buffer.char_at(at).is_some()).unwrap_or(0);
                        buffer.slice(0..end).unwrap_or_default()
                    };
                    Traits {
                        stylesheet: xmlcraft_engine::xslt_complete::xslt_prefix(&text).is_some(),
                        invoice: small && xmlcraft_engine::einvoice::detect_einvoice(&text).is_some(),
                        styled: xmlcraft_engine::preview::names_stylesheet(&text),
                        xbrl: small && xmlcraft_engine::xbrl::recognised(&text),
                        ..Traits::default()
                    }
                }
                // (Inline XBRL is XHTML.)
                DocKind::Html if small => Traits { xbrl: xmlcraft_engine::xbrl::recognised(&doc.editor().text()), ..Traits::default() },
                DocKind::Json | DocKind::Yaml if small && (language.is_json_like() || language.is_yaml()) => Traits {
                    openapi: xmlcraft_engine::rest::describe(&doc.editor().text(), language.is_yaml()).is_ok_and(|d| !d.operations.is_empty()),
                    ..Traits::default()
                },
                _ => Traits::default(),
            }
        });
        // The root namespace is the analysis's, which arrives after the text: looked at every time (a comparison), not kept.
        // (Whether it is the XML of a PDF does not change with the text.)
        let traits = Traits {
            wsdl: root_namespace.as_deref().is_some_and(xmlcraft_engine::soap::is_wsdl_namespace),
            svg: root_namespace.as_deref() == Some(xmlcraft_engine::preview::SVG_NAMESPACE),
            pdf,
            ..traits
        };
        Some(bar_kind(kind, traits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command ids a kind gets, a Schema menu written as `[…]`.
    fn ids(kind: BarKind) -> Vec<String> {
        kind_actions(kind)
            .iter()
            .map(|a| match a {
                KindAction::Command { id, .. } => (*id).to_owned(),
                KindAction::SchemaMenu(ids) => format!("[{}]", ids.join(" ")),
            })
            .collect()
    }

    #[test]
    fn each_kind_of_document_gets_its_actions() {
        let menu = "[xml.assign_schema xml.generate_schema xml.load_schema xml.schema_resolution xml.map_schema xml.schema_diagram]";
        assert_eq!(ids(BarKind::Xml), [menu, "xml.xpath"]);
        assert_eq!(ids(BarKind::Xsd), ["xml.schema_diagram", "xml.generate_sample", "xml.check", "file.convert"]);
        assert_eq!(ids(BarKind::Grammar), ["xml.generate_sample", "xml.check", "file.convert"]);
        assert!(ids(BarKind::RelaxNg).is_empty());
        assert_eq!(ids(BarKind::Stylesheet), ["xml.transform", "xml.xpath"]);
        assert_eq!(ids(BarKind::Wsdl), ["xml.soap"]);
        assert_eq!(ids(BarKind::Data), ["[xml.assign_schema file.generate_schema file.generate_sample]", "file.convert"]);
        assert_eq!(ids(BarKind::OpenApi), ["xml.openapi", "[xml.assign_schema file.generate_schema file.generate_sample]", "file.convert"]);
        assert_eq!(ids(BarKind::Html), ["xml.preview"]);
        assert_eq!(ids(BarKind::Rendered), [menu, "xml.xpath", "xml.preview"]);
        assert_eq!(ids(BarKind::Invoice), ["xml.einvoice", "xml.validate_invoice"]);
        assert_eq!(ids(BarKind::Xbrl), ["xml.xbrl", "xml.preview"]);
    }

    #[test]
    fn every_action_is_a_registry_command_so_the_palette_has_it_too() {
        for kind in [
            BarKind::Xml,
            BarKind::Rendered,
            BarKind::Grammar,
            BarKind::RelaxNg,
            BarKind::Xsd,
            BarKind::Stylesheet,
            BarKind::Wsdl,
            BarKind::Data,
            BarKind::OpenApi,
            BarKind::Html,
            BarKind::Invoice,
            BarKind::Xbrl,
        ] {
            for action in kind_actions(kind) {
                let ids: &[&str] = match action {
                    KindAction::Command { id, .. } => std::slice::from_ref(id),
                    KindAction::SchemaMenu(ids) => ids,
                };
                for id in ids {
                    assert!(xmlcraft_engine::commands::command(id).is_some(), "{kind:?}: {id}");
                }
            }
        }
    }

    #[test]
    fn what_the_text_is_refines_the_kind_of_document() {
        let none = Traits::default();
        assert_eq!(bar_kind(DocKind::Xml, none), BarKind::Xml);
        assert_eq!(bar_kind(DocKind::Xml, Traits { stylesheet: true, ..none }), BarKind::Stylesheet);
        assert_eq!(bar_kind(DocKind::Xml, Traits { wsdl: true, ..none }), BarKind::Wsdl);
        assert_eq!(bar_kind(DocKind::Xsd, Traits { stylesheet: true, ..none }), BarKind::Xsd, "a schema stays a schema");
        assert_eq!(bar_kind(DocKind::Dtd, none), BarKind::Grammar);
        assert_eq!(bar_kind(DocKind::Json, none), BarKind::Data);
        assert_eq!(bar_kind(DocKind::Yaml, Traits { openapi: true, ..none }), BarKind::OpenApi);
        assert_eq!(bar_kind(DocKind::Xml, Traits { openapi: true, ..none }), BarKind::Xml, "OpenAPI is JSON or YAML");
        assert_eq!(bar_kind(DocKind::Html, none), BarKind::Html);
        assert_eq!(bar_kind(DocKind::Xml, Traits { invoice: true, ..none }), BarKind::Invoice);
        assert_eq!(bar_kind(DocKind::Xml, Traits { pdf: true, ..none }), BarKind::Invoice, "the XML of a PDF is an invoice's");
        assert_eq!(bar_kind(DocKind::Json, Traits { invoice: true, ..none }), BarKind::Data, "an invoice is XML");
        assert_eq!(bar_kind(DocKind::Xml, Traits { styled: true, ..none }), BarKind::Rendered, "it names a stylesheet");
        assert_eq!(bar_kind(DocKind::Xml, Traits { svg: true, ..none }), BarKind::Rendered, "an SVG image");
        assert_eq!(bar_kind(DocKind::Xml, Traits { styled: true, stylesheet: true, ..none }), BarKind::Stylesheet, "a stylesheet stays one");
        assert_eq!(bar_kind(DocKind::Xml, Traits { styled: true, invoice: true, ..none }), BarKind::Invoice, "an invoice stays one");
        assert_eq!(bar_kind(DocKind::Xml, Traits { xbrl: true, ..none }), BarKind::Xbrl);
        assert_eq!(bar_kind(DocKind::Html, Traits { xbrl: true, ..none }), BarKind::Xbrl, "Inline XBRL");
        assert_eq!(bar_kind(DocKind::Json, Traits { xbrl: true, ..none }), BarKind::Data);
    }

    #[test]
    fn the_icons_of_a_narrow_command_bar_tell_its_buttons_apart() {
        // (In a narrow window the bar is icons alone: Validate, Format, then the actions of the kind.)
        let icon = |id: &str| xmlcraft_engine::commands::command(id).expect("a command").icon;
        for kind in [
            BarKind::Xml,
            BarKind::Rendered,
            BarKind::Grammar,
            BarKind::RelaxNg,
            BarKind::Xsd,
            BarKind::Stylesheet,
            BarKind::Wsdl,
            BarKind::Data,
            BarKind::OpenApi,
            BarKind::Html,
            BarKind::XQuery,
            BarKind::Invoice,
            BarKind::Xbrl,
        ] {
            let mut icons = vec![icon("xml.validate"), icon("xml.pretty_print")];
            for action in kind_actions(kind) {
                icons.push(match action {
                    KindAction::Command { id, .. } => icon(id),
                    KindAction::SchemaMenu(_) => "file-code",
                });
            }
            let mut unique = icons.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(unique.len(), icons.len(), "{kind:?}: {icons:?}");
        }
    }
}
