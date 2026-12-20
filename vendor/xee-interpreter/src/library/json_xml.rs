//! XmlCraft patch: `fn:json-to-xml` and `fn:xml-to-json` (F&O 3.1 §17.5.4–§17.5.5, the XML representation of JSON of §17.5.3),
//! written from the specification.
//!
//! JSON and XML are untrusted: the parser is bounded in depth ([`MAX_DEPTH`]; deeper is XPDY0130), the output is checked against
//! the string limit, and nothing is indexed.

use xee_schema_type::Xs;
use xee_xpath_macros::xpath_fn;
use xot::Xot;

use crate::atomic::Atomic;
use crate::context::DynamicContext;
use crate::error;
use crate::function;
use crate::function::StaticFunctionDescription;
use crate::interpreter::Interpreter;
use crate::sequence;
use crate::wrap_xpath_fn;

/// The namespace of the XML representation of JSON.
const FN_NS: &str = "http://www.w3.org/2005/xpath-functions";
/// The deepest nesting of arrays and objects read or written.
const MAX_DEPTH: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Duplicates {
    Reject,
    UseFirst,
    Retain,
}

struct ToXml<'a, 'i> {
    chars: Vec<char>,
    pos: usize,
    escape: bool,
    duplicates: Duplicates,
    fallback: Option<function::Function>,
    interpreter: &'a mut Interpreter<'i>,
    out: String,
}

fn xml_escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#xD;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            c => out.push(c),
        }
    }
}

fn is_xml_char(c: char) -> bool {
    matches!(c, '\u{9}' | '\u{A}' | '\u{D}' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

/// A character escape-mode output writes as a JSON escape.
fn special(c: char) -> bool {
    matches!(c as u32, 0..=0x1F | 0x7F..=0x9F) || c == '\\' || !is_xml_char(c)
}

fn json_escape_char(c: char, out: &mut String) {
    match c {
        '\\' => out.push_str("\\\\"),
        '"' => out.push_str("\\\""),
        '\u{8}' => out.push_str("\\b"),
        '\u{C}' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c => out.push_str(&format!("\\u{:04X}", c as u32)),
    }
}

/// One code unit of a JSON string: a character, or a lone surrogate from a `\u` escape.
enum Unit {
    Char(char),
    Lone(u16),
}

impl ToXml<'_, '_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
    }

    fn fail<T>(&self) -> error::Result<T> {
        Err(error::Error::FOJS0001)
    }

    fn expect(&mut self, c: char) -> error::Result<()> {
        if self.peek() == Some(c) {
            self.pos += 1;
            Ok(())
        } else {
            self.fail()
        }
    }

    fn literal(&mut self, word: &str) -> error::Result<()> {
        for c in word.chars() {
            self.expect(c)?;
        }
        Ok(())
    }

    fn hex4(&mut self) -> error::Result<u16> {
        let mut v: u16 = 0;
        for _ in 0..4 {
            let d = self
                .peek()
                .and_then(|c| c.to_digit(16))
                .ok_or(error::Error::FOJS0001)?;
            v = v.wrapping_mul(16).wrapping_add(d as u16);
            self.pos += 1;
        }
        Ok(v)
    }

    /// The code units of a string (after its opening quote, through its closing one).
    fn string_units(&mut self) -> error::Result<Vec<Unit>> {
        let mut units = Vec::new();
        loop {
            let c = self.peek().ok_or(error::Error::FOJS0001)?;
            self.pos += 1;
            match c {
                '"' => return Ok(units),
                '\\' => {
                    let e = self.peek().ok_or(error::Error::FOJS0001)?;
                    self.pos += 1;
                    let ch = match e {
                        '"' => '"',
                        '\\' => '\\',
                        '/' => '/',
                        'b' => '\u{8}',
                        'f' => '\u{C}',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        'u' => {
                            let first = self.hex4()?;
                            if (0xD800..0xDC00).contains(&first)
                                && self.chars.get(self.pos) == Some(&'\\')
                                && self.chars.get(self.pos + 1) == Some(&'u')
                            {
                                let save = self.pos;
                                self.pos += 2;
                                let second = self.hex4()?;
                                if (0xDC00..0xE000).contains(&second) {
                                    let cp = 0x10000
                                        + ((u32::from(first) - 0xD800) << 10)
                                        + (u32::from(second) - 0xDC00);
                                    units.push(
                                        char::from_u32(cp).map_or(Unit::Lone(first), Unit::Char),
                                    );
                                    continue;
                                }
                                self.pos = save;
                            }
                            match char::from_u32(u32::from(first)) {
                                Some(c) => c,
                                None => {
                                    units.push(Unit::Lone(first));
                                    continue;
                                }
                            }
                        }
                        _ => return self.fail(),
                    };
                    units.push(Unit::Char(ch));
                }
                c if (c as u32) < 0x20 => return self.fail(),
                c => units.push(Unit::Char(c)),
            }
        }
    }

    /// A string's text for the XML: `(text, whether it is escaped)`.
    fn string_text(&mut self, units: &[Unit]) -> error::Result<(String, bool)> {
        let mut out = String::new();
        if self.escape {
            for u in units {
                match u {
                    Unit::Char(c) if special(*c) => json_escape_char(*c, &mut out),
                    Unit::Char(c) => out.push(*c),
                    Unit::Lone(v) => out.push_str(&format!("\\u{v:04X}")),
                }
            }
            let escaped = out.contains('\\');
            return Ok((out, escaped));
        }
        for u in units {
            let bad = match u {
                Unit::Char(c) if is_xml_char(*c) => {
                    out.push(*c);
                    continue;
                }
                Unit::Char(c) => format!("\\u{:04X}", *c as u32),
                Unit::Lone(v) => format!("\\u{v:04X}"),
            };
            out.push_str(&self.replacement(&bad)?);
        }
        Ok((out, false))
    }

    /// What replaces a character XML does not allow: the fallback function's result, or U+FFFD.
    fn replacement(&mut self, escaped: &str) -> error::Result<String> {
        let Some(f) = self.fallback.clone() else {
            return Ok("\u{FFFD}".to_owned());
        };
        let arg: sequence::Sequence = Atomic::from(escaped.to_owned()).into();
        let result = self.interpreter.call_function_with_arguments(&f, &[arg])?;
        let mut s = String::new();
        for item in result.iter() {
            s.push_str(&item.to_atomic()?.into_canonical());
        }
        Ok(s)
    }

    fn open(&mut self, name: &str, depth: usize, attributes: &str) {
        self.out.push('<');
        self.out.push_str(name);
        if depth == 0 {
            self.out.push_str(" xmlns=\"");
            self.out.push_str(FN_NS);
            self.out.push('"');
        }
        self.out.push_str(attributes);
        self.out.push('>');
    }

    fn close(&mut self, name: &str) {
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push('>');
    }

    fn value(&mut self, depth: usize, key: &str) -> error::Result<()> {
        if depth > MAX_DEPTH {
            return Err(error::Error::XPDY0130);
        }
        crate::limits::string(self.out.len())?;
        self.ws();
        match self.peek() {
            Some('{') => {
                self.pos += 1;
                self.open("map", depth, key);
                let mut seen: Vec<String> = Vec::new();
                self.ws();
                if self.peek() == Some('}') {
                    self.pos += 1;
                } else {
                    loop {
                        self.ws();
                        self.expect('"')?;
                        let units = self.string_units()?;
                        // Keys are compared as their characters (an escape and the character it stands for are one key).
                        let plain: String = units
                            .iter()
                            .map(|u| match u {
                                Unit::Char(c) => c.to_string(),
                                Unit::Lone(v) => format!("\\u{v:04X}"),
                            })
                            .collect();
                        let duplicate = seen.contains(&plain);
                        if duplicate && self.duplicates == Duplicates::Reject {
                            return Err(error::Error::FOJS0003);
                        }
                        let (text, escaped) = self.string_text(&units)?;
                        let mut attrs = String::from(" key=\"");
                        xml_escape(&text, &mut attrs);
                        attrs.push('"');
                        if escaped {
                            attrs.push_str(" escaped-key=\"true\"");
                        }
                        self.ws();
                        self.expect(':')?;
                        if duplicate && self.duplicates == Duplicates::UseFirst {
                            // Parsed, then dropped.
                            let mark = self.out.len();
                            self.value(depth + 1, &attrs)?;
                            self.out.truncate(mark);
                        } else {
                            self.value(depth + 1, &attrs)?;
                        }
                        seen.push(plain);
                        self.ws();
                        match self.peek() {
                            Some(',') => self.pos += 1,
                            Some('}') => {
                                self.pos += 1;
                                break;
                            }
                            _ => return self.fail(),
                        }
                    }
                }
                self.close("map");
            }
            Some('[') => {
                self.pos += 1;
                self.open("array", depth, key);
                self.ws();
                if self.peek() == Some(']') {
                    self.pos += 1;
                } else {
                    loop {
                        self.value(depth + 1, "")?;
                        self.ws();
                        match self.peek() {
                            Some(',') => self.pos += 1,
                            Some(']') => {
                                self.pos += 1;
                                break;
                            }
                            _ => return self.fail(),
                        }
                    }
                }
                self.close("array");
            }
            Some('"') => {
                self.pos += 1;
                let units = self.string_units()?;
                let (text, escaped) = self.string_text(&units)?;
                let attrs = if escaped {
                    format!("{key} escaped=\"true\"")
                } else {
                    key.to_owned()
                };
                self.open("string", depth, &attrs);
                xml_escape(&text, &mut self.out);
                self.close("string");
            }
            Some('t') => {
                self.literal("true")?;
                self.open("boolean", depth, key);
                self.out.push_str("true");
                self.close("boolean");
            }
            Some('f') => {
                self.literal("false")?;
                self.open("boolean", depth, key);
                self.out.push_str("false");
                self.close("boolean");
            }
            Some('n') => {
                self.literal("null")?;
                self.open("null", depth, key);
                self.close("null");
            }
            Some(c) if c == '-' || c.is_ascii_digit() => {
                let start = self.pos;
                if self.peek() == Some('-') {
                    self.pos += 1;
                }
                match self.peek() {
                    Some('0') => self.pos += 1,
                    Some(c) if c.is_ascii_digit() => {
                        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                            self.pos += 1;
                        }
                    }
                    _ => return self.fail(),
                }
                if self.peek() == Some('.') {
                    self.pos += 1;
                    if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        return self.fail();
                    }
                    while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        self.pos += 1;
                    }
                }
                if matches!(self.peek(), Some('e' | 'E')) {
                    self.pos += 1;
                    if matches!(self.peek(), Some('+' | '-')) {
                        self.pos += 1;
                    }
                    if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        return self.fail();
                    }
                    while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        self.pos += 1;
                    }
                }
                let number: String = self
                    .chars
                    .get(start..self.pos)
                    .unwrap_or(&[])
                    .iter()
                    .collect();
                self.open("number", depth, key);
                self.out.push_str(&number);
                self.close("number");
            }
            _ => return self.fail(),
        }
        Ok(())
    }
}

fn json_to_xml_with(
    context: &DynamicContext,
    interpreter: &mut Interpreter,
    json: &str,
    options: Option<&function::Map>,
) -> error::Result<Option<xot::Node>> {
    let mut escape = false;
    let mut duplicates = Duplicates::Retain;
    let mut fallback = None;
    if let Some(map) = options {
        let c = sequence::OptionParameterConverter::new(
            map,
            context.static_context(),
            interpreter.xot(),
        );
        let _liberal: bool = c
            .option_with_default("liberal", Xs::Boolean, false)
            .map_err(|_| error::Error::FOJS0005)?;
        let validate: bool = c
            .option_with_default("validate", Xs::Boolean, false)
            .map_err(|_| error::Error::FOJS0005)?;
        escape = c
            .option_with_default("escape", Xs::Boolean, false)
            .map_err(|_| error::Error::FOJS0005)?;
        let d: String = c
            .option_with_default(
                "duplicates",
                Xs::String,
                if validate {
                    "reject".to_owned()
                } else {
                    "retain".to_owned()
                },
            )
            .map_err(|_| error::Error::FOJS0005)?;
        duplicates = match d.as_str() {
            "reject" => Duplicates::Reject,
            "use-first" => Duplicates::UseFirst,
            "retain" if !validate => Duplicates::Retain,
            _ => return Err(error::Error::FOJS0005),
        };
        if let Some(f) = map.get(&Atomic::from("fallback".to_owned())) {
            let item = f.clone().one().map_err(|_| error::Error::FOJS0005)?;
            let function = item.to_function().map_err(|_| error::Error::FOJS0005)?;
            if escape {
                // (The fallback function and escaping are exclusive.)
                return Err(error::Error::FOJS0005);
            }
            fallback = Some(function);
        }
        if validate {
            // Validation needs a schema-aware processor.
            return Err(error::Error::FOJS0004);
        }
    }
    let xml = {
        let mut p = ToXml {
            chars: json.chars().collect(),
            pos: 0,
            escape,
            duplicates,
            fallback,
            interpreter,
            out: String::new(),
        };
        p.value(0, "")?;
        p.ws();
        if p.pos < p.chars.len() {
            return Err(error::Error::FOJS0001);
        }
        p.out
    };
    crate::limits::string(xml.len())?;
    let documents = context.documents();
    let handle = documents
        .borrow_mut()
        .add_string(interpreter.xot_mut(), None, &xml)
        .map_err(|_| error::Error::FOJS0001)?;
    let doc = documents
        .borrow()
        .get_node_by_handle(handle)
        .ok_or(error::Error::FOJS0001)?;
    Ok(Some(doc))
}

#[xpath_fn("fn:json-to-xml($json_text as xs:string?) as document-node()?")]
fn json_to_xml1(
    context: &DynamicContext,
    interpreter: &mut Interpreter,
    json_text: Option<&str>,
) -> error::Result<Option<xot::Node>> {
    match json_text {
        Some(j) => json_to_xml_with(context, interpreter, j, None),
        None => Ok(None),
    }
}

#[xpath_fn("fn:json-to-xml($json_text as xs:string?, $options as map(*)) as document-node()?")]
fn json_to_xml2(
    context: &DynamicContext,
    interpreter: &mut Interpreter,
    json_text: Option<&str>,
    options: function::Map,
) -> error::Result<Option<xot::Node>> {
    match json_text {
        Some(j) => json_to_xml_with(context, interpreter, j, Some(&options)),
        None => Ok(None),
    }
}

// ---- xml-to-json ----

fn invalid<T>() -> error::Result<T> {
    Err(error::Error::FOJS0006)
}

/// The element children of a map or array; text that is not white space, or an element outside the namespace, is invalid.
fn element_children(xot: &Xot, node: xot::Node) -> error::Result<Vec<xot::Node>> {
    let mut out = Vec::new();
    for c in xot.children(node) {
        if xot.is_element(c) {
            out.push(c);
        } else if let Some(t) = xot.text_str(c) {
            if !t.chars().all(|c| matches!(c, ' ' | '\t' | '\n' | '\r')) {
                return invalid();
            }
        }
    }
    Ok(out)
}

/// The text of a string, number, boolean or null (no element children allowed).
fn text_content(xot: &Xot, node: xot::Node) -> error::Result<String> {
    let mut s = String::new();
    for c in xot.children(node) {
        if xot.is_element(c) {
            return invalid();
        }
        if let Some(t) = xot.text_str(c) {
            s.push_str(t);
        }
    }
    Ok(s)
}

/// Check that an escaped string is a valid JSON string body (FOJS0007), returning it with the characters JSON needs escaped
/// escaped (an unescaped quote, control characters).
fn escaped_json(s: &str) -> error::Result<String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let e = chars.next().ok_or(error::Error::FOJS0007)?;
            match e {
                '"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't' => {
                    out.push('\\');
                    out.push(e);
                }
                'u' => {
                    out.push_str("\\u");
                    for _ in 0..4 {
                        let h = chars
                            .next()
                            .filter(char::is_ascii_hexdigit)
                            .ok_or(error::Error::FOJS0007)?;
                        out.push(h);
                    }
                }
                _ => return Err(error::Error::FOJS0007),
            }
        } else if c == '"' || matches!(c as u32, 0..=0x1F | 0x7F..=0x9F) {
            json_escape_char(c, &mut out);
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

/// A string written as JSON (without quotes): `"`, `\`, `/` and control characters escaped.
fn plain_json(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '/' => out.push_str("\\/"),
            c if c == '"' || c == '\\' || matches!(c as u32, 0..=0x1F | 0x7F..=0x9F) => {
                json_escape_char(c, out)
            }
            c => out.push(c),
        }
    }
}

/// The value a key or escaped key stands for (escapes undone), to find duplicates.
fn unescaped(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(c) => out.push(c),
                    None => {
                        out.push_str("\\u");
                        out.push_str(&hex);
                    }
                }
            }
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{C}'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

struct Attrs {
    key: Option<String>,
    escaped_key: bool,
    escaped: bool,
}

fn boolean_attribute(v: &str) -> error::Result<bool> {
    match v.trim() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => invalid(),
    }
}

fn attributes(xot: &Xot, node: xot::Node, local: &str) -> error::Result<Attrs> {
    let mut a = Attrs {
        key: None,
        escaped_key: false,
        escaped: false,
    };
    for (name, value) in xot.attributes(node).iter() {
        let (attr_local, ns) = xot.name_ns_str(name);
        if !ns.is_empty() {
            if ns == FN_NS {
                return invalid();
            }
            continue;
        }
        match attr_local {
            "key" => a.key = Some(value.clone()),
            "escaped-key" => a.escaped_key = boolean_attribute(value)?,
            "escaped" if local == "string" => a.escaped = boolean_attribute(value)?,
            _ => return invalid(),
        }
    }
    Ok(a)
}

fn write_json(
    xot: &Xot,
    node: xot::Node,
    depth: usize,
    in_map: bool,
    out: &mut String,
) -> error::Result<()> {
    if depth > MAX_DEPTH {
        return Err(error::Error::XPDY0130);
    }
    crate::limits::string(out.len())?;
    let Some(element) = xot.element(node) else {
        return invalid();
    };
    let (local, ns) = xot.name_ns_str(element.name());
    if ns != FN_NS {
        return invalid();
    }
    let attrs = attributes(xot, node, local)?;
    if attrs.key.is_some() != in_map || (attrs.escaped_key && attrs.key.is_none()) {
        return invalid();
    }
    if let Some(key) = &attrs.key {
        out.push('"');
        if attrs.escaped_key {
            out.push_str(&escaped_json(key)?);
        } else {
            plain_json(key, out);
        }
        out.push_str("\":");
    }
    match local {
        "map" => {
            out.push('{');
            let mut keys: Vec<String> = Vec::new();
            for (i, c) in element_children(xot, node)?.into_iter().enumerate() {
                let a = xot.element(c).map(|_| attributes(xot, c, "")).transpose();
                // (The key's own checks happen when the member is written.)
                if let Ok(Some(Attrs {
                    key: Some(k),
                    escaped_key,
                    ..
                })) = a
                {
                    let k = if escaped_key { unescaped(&k) } else { k };
                    if keys.contains(&k) {
                        return invalid();
                    }
                    keys.push(k);
                }
                if i > 0 {
                    out.push(',');
                }
                write_json(xot, c, depth + 1, true, out)?;
            }
            out.push('}');
        }
        "array" => {
            out.push('[');
            for (i, c) in element_children(xot, node)?.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json(xot, c, depth + 1, false, out)?;
            }
            out.push(']');
        }
        "string" => {
            let text = text_content(xot, node)?;
            out.push('"');
            if attrs.escaped {
                out.push_str(&escaped_json(&text)?);
            } else {
                plain_json(&text, out);
            }
            out.push('"');
        }
        "number" => {
            let text = text_content(xot, node)?;
            let t = text.trim();
            let d: f64 = t.parse().map_err(|_| error::Error::FOJS0006)?;
            let lexical_ok = !t.is_empty()
                && t.chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'));
            if !d.is_finite() || !lexical_ok {
                return invalid();
            }
            out.push_str(&Atomic::Double(d.into()).into_canonical());
        }
        "boolean" => {
            let text = text_content(xot, node)?;
            out.push_str(if boolean_attribute(&text)? {
                "true"
            } else {
                "false"
            });
        }
        "null" => {
            if !text_content(xot, node)?.is_empty() {
                return invalid();
            }
            out.push_str("null");
        }
        _ => return invalid(),
    }
    Ok(())
}

fn xml_to_json_with(xot: &Xot, input: xot::Node) -> error::Result<String> {
    let node = if xot.is_document(input) {
        let mut elements = element_children(xot, input)?;
        if elements.len() != 1 {
            return invalid();
        }
        elements.pop().ok_or(error::Error::FOJS0006)?
    } else {
        input
    };
    let mut out = String::new();
    write_json(xot, node, 0, false, &mut out)?;
    Ok(out)
}

#[xpath_fn("fn:xml-to-json($input as node()?) as xs:string?")]
fn xml_to_json1(
    interpreter: &mut Interpreter,
    input: Option<xot::Node>,
) -> error::Result<Option<String>> {
    input
        .map(|n| xml_to_json_with(interpreter.xot(), n))
        .transpose()
}

#[xpath_fn("fn:xml-to-json($input as node()?, $options as map(*)) as xs:string?")]
fn xml_to_json2(
    context: &DynamicContext,
    interpreter: &mut Interpreter,
    input: Option<xot::Node>,
    options: function::Map,
) -> error::Result<Option<String>> {
    let c = sequence::OptionParameterConverter::new(
        &options,
        context.static_context(),
        interpreter.xot(),
    );
    let _indent: bool = c
        .option_with_default("indent", Xs::Boolean, false)
        .map_err(|_| error::Error::FOJS0005)?;
    input
        .map(|n| xml_to_json_with(interpreter.xot(), n))
        .transpose()
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![
        wrap_xpath_fn!(json_to_xml1),
        wrap_xpath_fn!(json_to_xml2),
        wrap_xpath_fn!(xml_to_json1),
        wrap_xpath_fn!(xml_to_json2),
    ]
}
