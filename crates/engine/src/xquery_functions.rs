//! The functions of XQuery 3.1 (W3C XPath and XQuery Functions and Operators 3.1: `fn:`, `math:`, `map:`, `array:`): the name, the
//! parameters as written in the specification's signatures (`?` marks one that may be left out, `…` any number more), and a short
//! description written for this editor. Completion and hover in an XQuery document show them.

/// One built-in function: its name (with its prefix, except for `fn:`), its parameters and what it does.
pub(crate) struct Builtin {
    pub name: &'static str,
    pub params: &'static str,
    pub about: &'static str,
}

impl Builtin {
    /// `name(params)`.
    pub(crate) fn signature(&self) -> String {
        format!("{}({})", self.name, self.params)
    }

    /// The fewest and the most arguments it takes (`usize::MAX` for a function that takes any number).
    pub(crate) fn arity(&self) -> (usize, usize) {
        if self.params.is_empty() {
            return (0, 0);
        }
        let parts: Vec<&str> = self.params.split(',').map(str::trim).collect();
        if parts.iter().any(|p| p.contains('…')) {
            return (parts.len().saturating_sub(1), usize::MAX);
        }
        let optional = parts.iter().filter(|p| p.ends_with('?')).count();
        (parts.len().saturating_sub(optional), parts.len())
    }
}

const fn f(name: &'static str, params: &'static str, about: &'static str) -> Builtin {
    Builtin { name, params, about }
}

pub(crate) const BUILTINS: &[Builtin] = &[
    // Accessors and errors
    f("node-name", "$arg?", "The name of a node as a QName (empty for a node without a name)."),
    f("nilled", "$arg?", "Whether an element is nilled (xsi:nil); empty for other nodes."),
    f("string", "$arg?", "The string value of an item (the context item when none is given)."),
    f("data", "$arg?", "The typed values of the items (atomization)."),
    f("base-uri", "$arg?", "The base URI of a node."),
    f("document-uri", "$arg?", "The URI of a document node, if it has one."),
    f("error", "$code?, $description?, $object?", "Stops the query with an error code, a message and an optional value."),
    f("trace", "$value, $label?", "Returns the value unchanged and records it (with the label) for debugging."),
    // Numbers
    f("abs", "$arg", "The absolute value of a number."),
    f("ceiling", "$arg", "The smallest whole number not less than the argument."),
    f("floor", "$arg", "The largest whole number not greater than the argument."),
    f("round", "$arg, $precision?", "Rounds to the nearest number (halves upward), optionally to a number of decimal places."),
    f("round-half-to-even", "$arg, $precision?", "Rounds to the nearest number, halves to the even neighbour (banker's rounding)."),
    f("number", "$arg?", "Converts to an xs:double; NaN when that is not possible."),
    f("format-integer", "$value, $picture, $lang?", "Writes an integer as text after a picture (`001`, `i`, `w`, `a` …)."),
    f("format-number", "$value, $picture, $decimal-format-name?", "Writes a number as text after a picture such as `#,##0.00`."),
    f("random-number-generator", "$seed?", "A map with a random number and a function that gives the next generator."),
    f("math:pi", "", "The number π."),
    f("math:exp", "$arg", "e raised to the power of the argument."),
    f("math:exp10", "$arg", "10 raised to the power of the argument."),
    f("math:log", "$arg", "The natural logarithm."),
    f("math:log10", "$arg", "The base-10 logarithm."),
    f("math:pow", "$x, $y", "x raised to the power y."),
    f("math:sqrt", "$arg", "The square root."),
    f("math:sin", "$theta", "The sine of an angle in radians."),
    f("math:cos", "$theta", "The cosine of an angle in radians."),
    f("math:tan", "$theta", "The tangent of an angle in radians."),
    f("math:asin", "$arg", "The arc sine, in radians."),
    f("math:acos", "$arg", "The arc cosine, in radians."),
    f("math:atan", "$arg", "The arc tangent, in radians."),
    f("math:atan2", "$y, $x", "The angle of the point (x, y) from the x axis, in radians."),
    // Strings
    f("codepoints-to-string", "$arg", "The string made of these Unicode code points."),
    f("string-to-codepoints", "$arg", "The Unicode code points of a string."),
    f("compare", "$comparand1, $comparand2, $collation?", "-1, 0 or 1 as the first string sorts before, equal to or after the second."),
    f("codepoint-equal", "$comparand1, $comparand2", "Whether two strings have the same code points."),
    f("collation-key", "$key, $collation?", "A value whose order is the order of the strings under the collation."),
    f("contains-token", "$input, $token, $collation?", "Whether a whitespace-separated list holds the token."),
    f("concat", "$arg1, $arg2, …", "The strings joined, with nothing between them."),
    f("string-join", "$arg1, $arg2?", "The strings joined with the separator between them."),
    f("substring", "$sourceString, $start, $length?", "Part of a string, from a position (counted from 1), optionally of a length."),
    f("string-length", "$arg?", "The number of characters of a string."),
    f("normalize-space", "$arg?", "Trims the string and makes each run of whitespace one space."),
    f("normalize-unicode", "$arg, $normalizationForm?", "The string in a Unicode normalization form (NFC by default)."),
    f("upper-case", "$arg", "The string in upper case."),
    f("lower-case", "$arg", "The string in lower case."),
    f("translate", "$arg, $mapString, $transString", "Replaces characters one by one (a character without a counterpart is removed)."),
    f("contains", "$arg1, $arg2, $collation?", "Whether the first string contains the second."),
    f("starts-with", "$arg1, $arg2, $collation?", "Whether the first string starts with the second."),
    f("ends-with", "$arg1, $arg2, $collation?", "Whether the first string ends with the second."),
    f("substring-before", "$arg1, $arg2, $collation?", "What comes before the first occurrence of the second string."),
    f("substring-after", "$arg1, $arg2, $collation?", "What comes after the first occurrence of the second string."),
    f("matches", "$input, $pattern, $flags?", "Whether a regular expression matches part of the string."),
    f("replace", "$input, $pattern, $replacement, $flags?", "Replaces each match of a regular expression ($1 … name the groups)."),
    f("tokenize", "$input, $pattern?, $flags?", "Splits a string where a regular expression matches (at whitespace with one argument)."),
    f("analyze-string", "$input, $pattern, $flags?", "An element that marks which parts of the string match the regular expression."),
    // URIs
    f("resolve-uri", "$relative, $base?", "A relative URI made absolute against a base."),
    f("encode-for-uri", "$uri-part", "Percent-escapes everything a URI path segment may not hold."),
    f("iri-to-uri", "$iri", "Percent-escapes the characters an IRI may hold and a URI may not."),
    f("escape-html-uri", "$uri", "Percent-escapes the characters outside printable ASCII, as HTML does."),
    // Booleans
    f("true", "", "The boolean true."),
    f("false", "", "The boolean false."),
    f("boolean", "$arg", "The effective boolean value of a sequence."),
    f("not", "$arg", "The opposite of the effective boolean value."),
    // Durations, dates and times
    f("years-from-duration", "$arg", "The years of a duration."),
    f("months-from-duration", "$arg", "The months of a duration."),
    f("days-from-duration", "$arg", "The days of a duration."),
    f("hours-from-duration", "$arg", "The hours of a duration."),
    f("minutes-from-duration", "$arg", "The minutes of a duration."),
    f("seconds-from-duration", "$arg", "The seconds of a duration."),
    f("dateTime", "$arg1, $arg2", "An xs:dateTime made of a date and a time."),
    f("year-from-dateTime", "$arg", "The year of a date and time."),
    f("month-from-dateTime", "$arg", "The month of a date and time."),
    f("day-from-dateTime", "$arg", "The day of the month of a date and time."),
    f("hours-from-dateTime", "$arg", "The hours of a date and time."),
    f("minutes-from-dateTime", "$arg", "The minutes of a date and time."),
    f("seconds-from-dateTime", "$arg", "The seconds of a date and time."),
    f("timezone-from-dateTime", "$arg", "The timezone of a date and time, as a duration."),
    f("year-from-date", "$arg", "The year of a date."),
    f("month-from-date", "$arg", "The month of a date."),
    f("day-from-date", "$arg", "The day of the month of a date."),
    f("timezone-from-date", "$arg", "The timezone of a date, as a duration."),
    f("hours-from-time", "$arg", "The hours of a time."),
    f("minutes-from-time", "$arg", "The minutes of a time."),
    f("seconds-from-time", "$arg", "The seconds of a time."),
    f("timezone-from-time", "$arg", "The timezone of a time, as a duration."),
    f("adjust-dateTime-to-timezone", "$arg, $timezone?", "The same moment in another timezone (or without one)."),
    f("adjust-date-to-timezone", "$arg, $timezone?", "The date moved to another timezone (or without one)."),
    f("adjust-time-to-timezone", "$arg, $timezone?", "The time moved to another timezone (or without one)."),
    f(
        "format-dateTime",
        "$value, $picture, $language?, $calendar?, $place?",
        "Writes a date and time after a picture such as `[D01].[M01].[Y0001]`.",
    ),
    f("format-date", "$value, $picture, $language?, $calendar?, $place?", "Writes a date after a picture such as `[D]. [MNn] [Y]`."),
    f("format-time", "$value, $picture, $language?, $calendar?, $place?", "Writes a time after a picture such as `[H01]:[m01]`."),
    f("parse-ietf-date", "$value", "Reads a date as written in HTTP and mail headers."),
    f("current-dateTime", "", "The date and time the query started (the same throughout the query)."),
    f("current-date", "", "The date the query started."),
    f("current-time", "", "The time the query started."),
    f("implicit-timezone", "", "The timezone used for values that have none."),
    // QNames and nodes
    f("resolve-QName", "$qname, $element", "A QName made from a lexical name, with the prefixes in scope on the element."),
    f("QName", "$paramURI, $paramQName", "A QName made from a namespace and a lexical name."),
    f("prefix-from-QName", "$arg", "The prefix of a QName."),
    f("local-name-from-QName", "$arg", "The local part of a QName."),
    f("namespace-uri-from-QName", "$arg", "The namespace of a QName."),
    f("namespace-uri-for-prefix", "$prefix, $element", "The namespace a prefix is bound to on the element."),
    f("in-scope-prefixes", "$element", "The prefixes bound on the element."),
    f("name", "$arg?", "The name of a node as written, with its prefix."),
    f("local-name", "$arg?", "The name of a node without its prefix."),
    f("namespace-uri", "$arg?", "The namespace of the name of a node."),
    f("lang", "$testlang, $node?", "Whether the node's xml:lang is the language or one of its sublanguages."),
    f("root", "$arg?", "The root of the tree the node belongs to."),
    f("path", "$arg?", "A path expression that selects the node, such as /Q{}a[1]/Q{}b[2]."),
    f("has-children", "$node?", "Whether the node has children."),
    f("innermost", "$nodes", "The nodes that are not ancestors of another of them."),
    f("outermost", "$nodes", "The nodes that are not descendants of another of them."),
    f("generate-id", "$arg?", "A name that identifies the node, the same each time it is asked for."),
    // Sequences
    f("index-of", "$seq, $search, $collation?", "The positions where the value occurs."),
    f("empty", "$arg", "Whether the sequence is empty."),
    f("exists", "$arg", "Whether the sequence has an item."),
    f("distinct-values", "$arg, $collation?", "The values with duplicates left out."),
    f("insert-before", "$target, $position, $inserts", "The sequence with items inserted before a position."),
    f("remove", "$target, $position", "The sequence without the item at a position."),
    f("head", "$arg", "The first item."),
    f("tail", "$arg", "Every item but the first."),
    f("reverse", "$arg", "The items in reverse order."),
    f("subsequence", "$sourceSeq, $startingLoc, $length?", "The items from a position (counted from 1), optionally that many."),
    f("unordered", "$sourceSeq", "The items, in an order the processor may choose."),
    f("zero-or-one", "$arg", "The sequence, or an error when it has more than one item."),
    f("one-or-more", "$arg", "The sequence, or an error when it is empty."),
    f("exactly-one", "$arg", "The sequence, or an error unless it has one item."),
    f("deep-equal", "$parameter1, $parameter2, $collation?", "Whether two sequences are equal item by item, nodes by their content."),
    f("count", "$arg", "The number of items."),
    f("avg", "$arg", "The average of the values."),
    f("max", "$arg, $collation?", "The largest value."),
    f("min", "$arg, $collation?", "The smallest value."),
    f("sum", "$arg, $zero?", "The sum of the values ($zero, 0 by default, when there are none)."),
    f("id", "$arg, $node?", "The elements whose ID is one of the values."),
    f("element-with-id", "$arg, $node?", "The elements that have a child or attribute of type ID with one of the values."),
    f("idref", "$arg, $node?", "The nodes of type IDREF that refer to one of the values."),
    // Documents and resources
    f("doc", "$uri", "The document at a URI."),
    f("doc-available", "$uri", "Whether doc() would return a document for the URI."),
    f("collection", "$arg?", "The items of a collection."),
    f("uri-collection", "$arg?", "The URIs of the documents of a collection."),
    f("unparsed-text", "$href, $encoding?", "The text of a resource, as a string."),
    f("unparsed-text-lines", "$href, $encoding?", "The lines of a resource."),
    f("unparsed-text-available", "$href, $encoding?", "Whether unparsed-text() would succeed."),
    f("environment-variable", "$name", "The value of an environment variable, if it is visible."),
    f("available-environment-variables", "", "The names of the environment variables that are visible."),
    f("parse-xml", "$arg", "A document node made by parsing the string as XML."),
    f("parse-xml-fragment", "$arg", "A document node made by parsing the string as an XML fragment."),
    f("serialize", "$arg, $params?", "The items written as text (XML, JSON, text …, as the parameters say)."),
    // The context
    f("position", "", "The position of the context item in the sequence being processed."),
    f("last", "", "The number of items in the sequence being processed."),
    f("default-collation", "", "The URI of the default collation."),
    f("default-language", "", "The default language."),
    f("static-base-uri", "", "The base URI of the query."),
    // Functions
    f("function-lookup", "$name, $arity", "The function with that name and arity, if there is one."),
    f("function-name", "$func", "The name of a function item."),
    f("function-arity", "$func", "The number of arguments a function item takes."),
    f("for-each", "$seq, $action", "The function applied to each item."),
    f("filter", "$seq, $f", "The items for which the function returns true."),
    f("fold-left", "$seq, $zero, $f", "Combines the items from the left, starting with $zero."),
    f("fold-right", "$seq, $zero, $f", "Combines the items from the right, starting with $zero."),
    f("for-each-pair", "$seq1, $seq2, $action", "The function applied to the items of two sequences, pair by pair."),
    f("sort", "$input, $collation?, $key?", "The items in order, optionally of a key function."),
    f("apply", "$function, $array", "Calls the function with the members of the array as its arguments."),
    f("load-xquery-module", "$module-uri, $options?", "Loads a library module and returns its functions and variables."),
    f("transform", "$options", "Runs an XSLT transformation."),
    // Maps
    f("map:merge", "$maps, $options?", "One map made of the entries of several."),
    f("map:size", "$map", "The number of entries."),
    f("map:keys", "$map", "The keys."),
    f("map:contains", "$map, $key", "Whether the map has an entry for the key."),
    f("map:get", "$map, $key", "The value for the key."),
    f("map:find", "$input, $key", "An array of the values for the key in every map within the input."),
    f("map:put", "$map, $key, $value", "The map with an entry added or replaced."),
    f("map:entry", "$key, $value", "A map with one entry."),
    f("map:remove", "$map, $keys", "The map without the entries for the keys."),
    f("map:for-each", "$map, $action", "The function applied to each key and value."),
    // Arrays
    f("array:size", "$array", "The number of members."),
    f("array:get", "$array, $position", "The member at a position (counted from 1)."),
    f("array:put", "$array, $position, $member", "The array with the member at a position replaced."),
    f("array:append", "$array, $appendage", "The array with a member added at the end."),
    f("array:subarray", "$array, $start, $length?", "The members from a position, optionally that many."),
    f("array:remove", "$array, $positions", "The array without the members at the positions."),
    f("array:insert-before", "$array, $position, $member", "The array with a member inserted before a position."),
    f("array:head", "$array", "The first member."),
    f("array:tail", "$array", "Every member but the first."),
    f("array:reverse", "$array", "The members in reverse order."),
    f("array:join", "$arrays", "One array made of the members of several."),
    f("array:for-each", "$array, $action", "The function applied to each member."),
    f("array:filter", "$array, $function", "The members for which the function returns true."),
    f("array:fold-left", "$array, $zero, $function", "Combines the members from the left."),
    f("array:fold-right", "$array, $zero, $function", "Combines the members from the right."),
    f("array:for-each-pair", "$array1, $array2, $function", "The function applied to the members of two arrays, pair by pair."),
    f("array:sort", "$array, $collation?, $key?", "The members in order, optionally of a key function."),
    f("array:flatten", "$input", "The members of the arrays (and arrays within them) as one sequence."),
    // JSON
    f("parse-json", "$json-text, $options?", "Maps, arrays and values read from JSON text."),
    f("json-doc", "$href, $options?", "Maps, arrays and values read from a JSON resource."),
    f("json-to-xml", "$json-text, $options?", "JSON text as XML in the fn namespace."),
    f("xml-to-json", "$input, $options?", "XML in the fn namespace written as JSON text."),
];

/// The built-in function of this name (written with `fn:` or without), if there is one.
pub(crate) fn builtin(name: &str) -> Option<&'static Builtin> {
    let name = name.strip_prefix("fn:").unwrap_or(name);
    BUILTINS.iter().find(|b| b.name == name)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_arities_are_read_from_the_parameters() {
        let mut names: Vec<&str> = BUILTINS.iter().map(|b| b.name).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "a name is listed twice");
        assert_eq!(builtin("fn:substring").map(Builtin::arity), Some((2, 3)));
        assert_eq!(builtin("concat").map(Builtin::arity), Some((2, usize::MAX)));
        assert_eq!(builtin("math:pi").map(Builtin::arity), Some((0, 0)));
        assert!(BUILTINS.iter().all(|b| b.about.ends_with('.') && !b.about.is_empty()));
    }
}
