use xee_xpath_compiler::context::Variables;
use xot::xmlname::NameStrInfo;
use xot::Xot;

use crate::ast_core as ast;
use crate::error::ElementError as Error;
use crate::instruction::SequenceConstructorParser;
use crate::staticeval::static_evaluate;
use crate::{content::Content, context::Context, element::XsltParser, names::Names, state::State};

type Result<V> = std::result::Result<V, Error>;

pub fn parse_transform(s: &str) -> Result<ast::Transform> {
    let mut xot = Xot::new();
    let names = Names::new(&mut xot);
    // XmlCraft patch: say why the text is not a stylesheet, and no panic.
    let (node, span_info) = xot
        .parse_with_span_info(s)
        .map_err(|e| Error::NotWellFormed(e.to_string()))?;
    let node = xot.document_element(node).map_err(|_| Error::Internal)?;
    let mut state = State::new(xot, span_info, names);

    let mut xot = Xot::new();
    static_evaluate(&mut state, node, Variables::new(), &mut xot)?;
    let parser = XsltParser::new(&state);
    // XmlCraft patch: a literal result element with xsl:version is a whole stylesheet (XSLT 3.0 §3.7, a simplified stylesheet).
    let in_xslt = state.xot.node_name_ref(node).ok().flatten().is_some_and(|n| n.namespace() == XSLT_NAMESPACE);
    if !in_xslt {
        if let Some(version) = state.xot.attributes(node).get(state.names.xsl_standard.version) {
            return parser.parse_simplified(node, version);
        }
    }
    parser.parse_transform(node)
}

const XSLT_NAMESPACE: &str = "http://www.w3.org/1999/XSL/Transform";

pub fn parse_sequence_constructor_item(s: &str) -> Result<ast::SequenceConstructorItem> {
    let mut xot = Xot::new();
    let names = Names::new(&mut xot);
    let (node, span_info) = xot.parse_with_span_info(s).unwrap();
    let state = State::new(xot, span_info, names);
    let node = state.xot.document_element(node).unwrap();

    if let Some(element) = state.xot.element(node) {
        let context = Context::new(state.xot.prefixes(node));
        let content = Content::new(node, &state, context);
        content.parse_element(
            element,
            ast::SequenceConstructorItem::parse_sequence_constructor_item,
        )
    } else {
        Err(Error::Internal)
    }
}
