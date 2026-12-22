/// XPath defines a standard function library, and this module implements
/// it.
mod accessor;
mod array;
mod boolean;
mod context;
mod datetime;
mod duration;
mod external;
mod fn_;
// XmlCraft patch: fn:format-number.
mod format_number;
// XmlCraft patch: fn:format-integer, fn:format-date, fn:format-dateTime, fn:format-time.
mod format_picture;
// XmlCraft patch: fn:unparsed-text and friends, fn:json-doc.
mod unparsed;
// XmlCraft patch: fn:json-to-xml, fn:xml-to-json.
mod json_xml;
// XmlCraft patch: fn:nilled, fn:default-language, fn:collation-key.
mod misc31;
// XmlCraft patch: public, for `set_xquery_host`.
pub mod hidden_xquery;
// XmlCraft patch: public, for `set_transform_host`.
pub mod hidden_transform;
mod hidden_xslt;
pub(crate) mod xslt_runtime;
// XmlCraft patch: keys, grouping and numbering of XmlCraft's XSLT compiler.
mod xslt_tables;
pub(crate) mod xslt_analyze;
pub(crate) mod xslt_iterate;
// XmlCraft patch: what the XSLT compiler asks about the stylesheet itself.
pub(crate) mod xslt_stylesheet;
mod hof;
mod id;
mod json;
mod map;
mod math;
mod node;
mod numeric;
mod parse;
mod qname;
mod sequence;
mod string;
mod uri;
mod xs;

use crate::function::StaticFunctionDescription;

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    let mut descriptions = Vec::new();
    descriptions.extend(fn_::static_function_descriptions());
    descriptions.extend(string::static_function_descriptions());
    descriptions.extend(xs::static_function_descriptions());
    descriptions.extend(numeric::static_function_descriptions());
    descriptions.extend(math::static_function_descriptions());
    descriptions.extend(boolean::static_function_descriptions());
    descriptions.extend(accessor::static_function_descriptions());
    descriptions.extend(duration::static_function_descriptions());
    descriptions.extend(datetime::static_function_descriptions());
    descriptions.extend(sequence::static_function_descriptions());
    descriptions.extend(node::static_function_descriptions());
    descriptions.extend(qname::static_function_descriptions());
    descriptions.extend(context::static_function_descriptions());
    descriptions.extend(hof::static_function_descriptions());
    descriptions.extend(array::static_function_descriptions());
    descriptions.extend(map::static_function_descriptions());
    descriptions.extend(hidden_xslt::static_function_descriptions());
    descriptions.extend(xslt_runtime::static_function_descriptions());
    descriptions.extend(hidden_xquery::static_function_descriptions());
    descriptions.extend(hidden_transform::static_function_descriptions());
    descriptions.extend(uri::static_function_descriptions());
    descriptions.extend(external::static_function_descriptions());
    descriptions.extend(parse::static_function_descriptions());
    descriptions.extend(json::static_function_descriptions());
    descriptions.extend(id::static_function_descriptions());
    descriptions.extend(format_number::static_function_descriptions());
    descriptions.extend(format_picture::static_function_descriptions());
    descriptions.extend(unparsed::static_function_descriptions());
    descriptions.extend(json_xml::static_function_descriptions());
    descriptions.extend(misc31::static_function_descriptions());
    descriptions
}
