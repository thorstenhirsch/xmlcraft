//! Go to definition in an XSLT stylesheet: from `xsl:call-template` to the named template (and from its `xsl:with-param` to the
//! parameter), from `$name` to the variable or parameter in scope there, from a call of a stylesheet function to its declaration, from
//! `mode`, `use-attribute-sets`, `use-character-maps`, `format` and `key('…', …)` to what they name, and from `xsl:include` or
//! `xsl:import` to the module. The included and imported modules are looked in too, read as a transformation reads them: through the
//! resolver and never from the web. What XPath itself binds (`for`, `let`, `some`, `every`) is followed within the one expression.

use std::ops::Range;

use xmlcraft_resolve::{Budget, Request, Resolver};
use xmlcraft_syntax::{SyntaxKind, SyntaxNode, decode_references, is_name_char, parse};
use xmlcraft_text::Buffer;

use crate::xsd_definition::{Definition, DefinitionKind};
use crate::xslt_complete::XSLT_NS;

/// The most modules read for one answer.
const MAX_MODULES: usize = 64;
/// The most ancestors looked through.
const MAX_DEPTH: usize = 512;

struct Module {
    location: String,
    text: String,
    document: SyntaxNode,
}

impl Module {
    fn new(location: String, text: String) -> Self {
        let document = parse(&text).syntax();
        Self { location, text, document }
    }

    /// The children of the stylesheet element.
    fn declarations(&self) -> impl Iterator<Item = SyntaxNode> {
        elements(&self.document).next().into_iter().flat_map(|root| elements(&root).collect::<Vec<_>>())
    }
}

/// An expanded name: the namespace (empty for none) and the local name.
type Name = (String, String);

/// What the place at the caret refers to.
#[derive(Debug)]
enum Wanted {
    /// A declaration of the stylesheet, by its kind and name.
    Declared(DefinitionKind, Name),
    /// A function, with the number of arguments of the call when it shows.
    Function(Name, Option<usize>),
    /// A parameter of a named template.
    Parameter { template: Name, parameter: Name },
    /// The module an `href` names.
    Module(String),
    /// Bound in the expression itself, at these bytes of the current text.
    Bound(Name, Range<usize>),
}

fn elements(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> {
    node.children().filter(|n| n.kind() == SyntaxKind::Element)
}

fn range_of(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

/// The name in the start tag of `element`, as written, and where it is.
fn tag_name(element: &SyntaxNode) -> Option<(String, Range<usize>)> {
    let tag = element.children().find(|n| n.kind() == SyntaxKind::StartTag)?;
    let name = tag.children_with_tokens().filter_map(|e| e.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
    let range = usize::from(name.text_range().start())..usize::from(name.text_range().end());
    Some((name.text().to_owned(), range))
}

struct Attribute {
    name: String,
    /// The bytes between the quotes.
    value: Range<usize>,
}

fn attributes(element: &SyntaxNode, text: &str) -> Vec<Attribute> {
    let Some(tag) = element.children().find(|n| n.kind() == SyntaxKind::StartTag) else { return Vec::new() };
    tag.children()
        .filter(|n| n.kind() == SyntaxKind::Attribute)
        .filter_map(|attribute| {
            let name = attribute.children_with_tokens().filter_map(|e| e.into_token()).find(|t| t.kind() == SyntaxKind::Name)?.text().to_owned();
            let whole = range_of(&attribute.children().find(|n| n.kind() == SyntaxKind::AttrValue)?);
            let written = text.get(whole.clone())?;
            let quote = written.chars().next().filter(|c| matches!(c, '"' | '\''));
            let start = whole.start.saturating_add(usize::from(quote.is_some()));
            let closed = quote.is_some_and(|q| written.len() > 1 && written.ends_with(q));
            let end = whole.end.saturating_sub(usize::from(closed)).max(start);
            Some(Attribute { name, value: start..end })
        })
        .collect()
}

fn attribute(element: &SyntaxNode, text: &str, name: &str) -> Option<Attribute> {
    attributes(element, text).into_iter().find(|a| a.name == name)
}

fn value_of<'a>(text: &'a str, attribute: &Attribute) -> &'a str {
    text.get(attribute.value.clone()).unwrap_or_default()
}

/// The namespace `prefix` (empty: the default) stands for at `element`.
fn namespace(element: &SyntaxNode, text: &str, prefix: &str) -> Option<String> {
    let declaration = if prefix.is_empty() { "xmlns".to_owned() } else { format!("xmlns:{prefix}") };
    element
        .ancestors()
        .take(MAX_DEPTH)
        .filter(|n| n.kind() == SyntaxKind::Element)
        .find_map(|n| attribute(&n, text, &declaration).map(|a| decode_references(value_of(text, &a))))
}

/// The local name of `element`, if it is in the XSLT namespace.
fn xsl_local(element: &SyntaxNode, text: &str) -> Option<String> {
    let (name, _) = tag_name(element)?;
    let (prefix, local) = name.split_once(':').unwrap_or(("", &name));
    (namespace(element, text, prefix).as_deref() == Some(XSLT_NS)).then(|| local.to_owned())
}

/// The expanded name a QName (or `Q{uri}local`) written at `element` stands for. An unprefixed name has no namespace.
fn expanded(element: &SyntaxNode, text: &str, qname: &str) -> Name {
    let qname = decode_references(qname.trim());
    if let Some((uri, local)) = qname.strip_prefix("Q{").and_then(|rest| rest.split_once('}')) {
        return (uri.to_owned(), local.to_owned());
    }
    match qname.split_once(':') {
        Some((prefix, local)) => (namespace(element, text, prefix).unwrap_or_else(|| prefix.to_owned()), local.to_owned()),
        None => (String::new(), qname),
    }
}

/// The `name` attribute of an `xsl:local` element, when its name is `name`.
fn declares(element: &SyntaxNode, text: &str, locals: &[&str], name: &Name) -> Option<Range<usize>> {
    let local = xsl_local(element, text)?;
    let written = attribute(element, text, "name")?;
    (locals.contains(&local.as_str()) && expanded(element, text, value_of(text, &written)) == *name).then_some(written.value)
}

/// The white-space-separated word of `value` at byte `at`.
fn word_at(value: &str, at: usize) -> Option<&str> {
    value
        .split_ascii_whitespace()
        .find(|word| {
            // (Each word is a piece of `value`: its offset is the difference of the two addresses.)
            let start = (word.as_ptr() as usize).saturating_sub(value.as_ptr() as usize);
            (start..=start.saturating_add(word.len())).contains(&at)
        })
        .filter(|word| !word.starts_with('#'))
}

fn is_qname_char(c: char) -> bool {
    is_name_char(c) || c == ':'
}

/// The string literal of `value` that byte `at` is in: where its quote opens and what it holds.
fn literal_at(value: &str, at: usize) -> Option<(usize, &str)> {
    let mut open: Option<(usize, char)> = None;
    for (i, c) in value.char_indices() {
        match open {
            Some((start, quote)) if c == quote => {
                if start < at && at <= i {
                    return Some((start, value.get(start.saturating_add(1)..i).unwrap_or_default()));
                }
                open = None;
            }
            Some(_) => {}
            None if c == '"' || c == '\'' => open = Some((i, c)),
            None => {}
        }
    }
    None
}

/// The number of arguments of the call whose `(` begins `args`.
fn arity(args: &str) -> Option<usize> {
    let (mut depth, mut commas, mut any, mut quote) = (0usize, 0usize, false, None);
    for c in args.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => {
                quote = Some(c);
                any = true;
            }
            (None, '(' | '[' | '{') => {
                any |= depth > 0;
                depth = depth.saturating_add(1);
            }
            (None, ')' | ']' | '}') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(if any { commas.saturating_add(1) } else { 0 });
                }
            }
            (None, ',') if depth == 1 => commas = commas.saturating_add(1),
            (None, c) => any |= !c.is_whitespace(),
        }
    }
    None
}

/// Where `for`, `let`, `some` or `every` of the expression bound `$written` before byte `upto`.
fn bound_in_expression(value: &str, upto: usize, written: &str) -> Option<Range<usize>> {
    let needle = format!("${written}");
    let mut found = None;
    for (at, _) in value.get(..upto)?.match_indices(&needle) {
        let end = at.saturating_add(needle.len());
        let rest = value.get(end..)?;
        if rest.starts_with(is_qname_char) && !rest.starts_with(":=") {
            continue;
        }
        let rest = rest.trim_start();
        let is_in = rest.strip_prefix("in").is_some_and(|after| after.starts_with(|c: char| c.is_whitespace() || c == '(' || c == '$'));
        if rest.starts_with(":=") || is_in {
            found = Some(at.saturating_add(1)..end);
        }
    }
    found
}

/// What the expression `value` (which begins at byte `from` of the text) names at its byte `at`.
fn in_expression(element: &SyntaxNode, text: &str, value: &str, from: usize, mut at: usize) -> Option<Wanted> {
    if let Some((quote, content)) = literal_at(value, at) {
        let before = value.get(..quote)?.trim_end();
        let call = before.strip_suffix('(')?.trim_end();
        let is_key = call.strip_suffix("key").is_some_and(|rest| !rest.ends_with(is_qname_char) || rest.ends_with("fn:"));
        return is_key.then(|| Wanted::Declared(DefinitionKind::Key, expanded(element, text, content)));
    }
    if value.get(at..)?.starts_with('$') {
        at = at.saturating_add(1);
    }
    let before = value.get(..at)?;
    let start = before.char_indices().rev().take_while(|(_, c)| is_qname_char(*c)).last().map_or(at, |(i, _)| i);
    let end = value.get(at..)?.find(|c: char| !is_qname_char(c)).map_or(value.len(), |n| at.saturating_add(n));
    // (`child::name`: the axis is not part of the name.)
    let whole = value.get(start..end)?;
    let skipped = whole.rfind("::").map_or(0, |i| i.saturating_add(2));
    let written = whole.get(skipped..)?.trim_matches(':');
    if written.is_empty() {
        return None;
    }
    let (head, after) = (value.get(..start.saturating_add(skipped))?, value.get(end..)?.trim_start());
    if head.ends_with('$') {
        let name = expanded(element, text, written);
        return Some(match bound_in_expression(value, end, written) {
            Some(range) => Wanted::Bound(name, from.saturating_add(range.start)..from.saturating_add(range.end)),
            None => Wanted::Declared(DefinitionKind::Variable, name),
        });
    }
    if after.starts_with('(') {
        return Some(Wanted::Function(expanded(element, text, written), arity(after)));
    }
    let arguments = after.strip_prefix('#')?;
    let digits: String = arguments.chars().take_while(char::is_ascii_digit).collect();
    Some(Wanted::Function(expanded(element, text, written), digits.parse().ok()))
}

/// The element that byte `offset` is in (the innermost) and what is named there.
fn reference(module: &Module, offset: usize) -> Option<(SyntaxNode, Wanted)> {
    let text = module.text.as_str();
    let element = module
        .document
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::Element)
        .filter(|n| {
            let range = range_of(n);
            range.start <= offset && offset <= range.end
        })
        .last()?;
    let local = xsl_local(&element, text);
    let Some(found) = attributes(&element, text).into_iter().find(|a| a.value.start <= offset && offset <= a.value.end) else {
        // A text value template (`expand-text="yes"`): a variable or a function in the text.
        let run = element
            .children_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| t.kind() == SyntaxKind::Text && usize::from(t.text_range().start()) <= offset && offset <= usize::from(t.text_range().end()))?;
        let from = usize::from(run.text_range().start());
        let wanted = in_expression(&element, text, run.text(), from, offset.saturating_sub(from))?;
        return Some((element, wanted));
    };
    let value = value_of(text, &found);
    let at = offset.saturating_sub(found.value.start);
    // (`use-attribute-sets` of a literal result element is written with the XSLT prefix.)
    let attribute_name = match (&local, found.name.split_once(':')) {
        (None, Some((prefix, rest))) if namespace(&element, text, prefix).as_deref() == Some(XSLT_NS) => rest.to_owned(),
        _ => found.name.clone(),
    };
    let named = |kind: DefinitionKind, written: &str| Some(Wanted::Declared(kind, expanded(&element, text, written)));
    let wanted = match (local.as_deref(), attribute_name.as_str()) {
        (Some("call-template"), "name") => named(DefinitionKind::Template, value),
        (Some("apply-templates" | "template"), "mode") => word_at(value, at).and_then(|word| named(DefinitionKind::Mode, word)),
        (Some("with-param"), "name") => {
            let call = element.parent().filter(|p| xsl_local(p, text).as_deref() == Some("call-template"))?;
            let template = attribute(&call, text, "name")?;
            Some(Wanted::Parameter { template: expanded(&call, text, value_of(text, &template)), parameter: expanded(&element, text, value) })
        }
        (_, "use-attribute-sets") => word_at(value, at).and_then(|word| named(DefinitionKind::AttributeSet, word)),
        (_, "use-character-maps") => word_at(value, at).and_then(|word| named(DefinitionKind::CharacterMap, word)),
        (Some("result-document"), "format") if !value.contains('{') => named(DefinitionKind::Output, value),
        (Some("include" | "import"), "href") => Some(Wanted::Module(decode_references(value))),
        _ => in_expression(&element, text, value, found.value.start, at),
    };
    Some((element, wanted?))
}

/// The variable or parameter `name` that is in scope at `element` and declared inside the template or function around it.
fn local_variable(element: &SyntaxNode, text: &str, name: &Name) -> Option<Range<usize>> {
    let mut node = element.clone();
    for _ in 0..MAX_DEPTH {
        let parent = node.parent().filter(|p| p.kind() == SyntaxKind::Element)?;
        // (The declarations of the stylesheet are visible before and after: they are looked up as such.)
        if parent.parent().is_none_or(|p| p.kind() == SyntaxKind::Document) {
            return None;
        }
        let mut sibling = node.prev_sibling();
        while let Some(before) = sibling {
            if before.kind() == SyntaxKind::Element
                && let Some(range) = declares(&before, text, &["variable", "param"], name)
            {
                return Some(range);
            }
            sibling = before.prev_sibling();
        }
        node = parent;
    }
    None
}

/// Read the module `href` names from `base`.
fn read(href: &str, base: &str, resolver: &Resolver, budget: &mut Budget) -> Result<(String, String), String> {
    if base.is_empty() && !(std::path::Path::new(href).is_absolute() || href.contains("://")) {
        return Err("there is no place to look from: save the stylesheet first".to_owned());
    }
    let found = resolver.resolve(&Request::uri(href, base).local_only(), budget).map_err(|f| f.message)?;
    let detected = xmlcraft_text::encoding::sniff(&found.bytes);
    let decoded = xmlcraft_text::encoding::decode(&found.bytes, &detected);
    if decoded.lossy {
        return Err(format!("{} cannot be read in its encoding", found.location));
    }
    Ok((found.location, decoded.text))
}

/// The stylesheet and what it includes and imports, the nearer ones first. A module that cannot be read is passed over.
fn modules(main: Module, resolver: &Resolver) -> Vec<Module> {
    let mut budget = Budget::default();
    let mut bytes = main.text.len();
    let mut found = vec![main];
    let mut next = 0;
    while let Some(module) = found.get(next) {
        next += 1;
        let hrefs: Vec<String> = module
            .declarations()
            .filter(|d| matches!(xsl_local(d, &module.text).as_deref(), Some("include" | "import")))
            .filter_map(|d| attribute(&d, &module.text, "href").map(|a| decode_references(value_of(&module.text, &a))))
            .collect();
        let base = module.location.clone();
        for href in hrefs {
            if found.len() >= MAX_MODULES {
                return found;
            }
            let Ok((location, text)) = read(&href, &base, resolver, &mut budget) else { continue };
            bytes = bytes.saturating_add(text.len());
            if bytes <= crate::analysis::MAX_ANALYSED_BYTES && !found.iter().any(|m| m.location == location) {
                found.push(Module::new(location, text));
            }
        }
    }
    found
}

/// Where the declaration `wanted` names is in `module`.
fn declared_in(module: &Module, kind: DefinitionKind, name: &Name) -> Option<Range<usize>> {
    let text = module.text.as_str();
    let local: &[&str] = match kind {
        DefinitionKind::Template => &["template"],
        DefinitionKind::Mode => &["mode"],
        DefinitionKind::Variable => &["variable", "param"],
        DefinitionKind::Key => &["key"],
        DefinitionKind::AttributeSet => &["attribute-set"],
        DefinitionKind::CharacterMap => &["character-map"],
        DefinitionKind::Output => &["output"],
        _ => return None,
    };
    module.declarations().find_map(|d| declares(&d, text, local, name))
}

/// The first template rule of `module` in the mode `name`: where its `mode` names it.
fn rule_in_mode(module: &Module, name: &Name) -> Option<Range<usize>> {
    let text = module.text.as_str();
    module.declarations().filter(|d| xsl_local(d, text).as_deref() == Some("template")).find_map(|d| {
        let modes = attribute(&d, text, "mode")?;
        let value = value_of(text, &modes);
        value.split_ascii_whitespace().find(|word| expanded(&d, text, word) == *name).map(|word| {
            let start = modes.value.start.saturating_add((word.as_ptr() as usize).saturating_sub(value.as_ptr() as usize));
            start..start.saturating_add(word.len())
        })
    })
}

fn function_in(module: &Module, name: &Name, arguments: Option<usize>) -> Option<Range<usize>> {
    let text = module.text.as_str();
    module.declarations().find_map(|d| {
        let range = declares(&d, text, &["function"], name)?;
        let parameters = elements(&d).filter(|p| xsl_local(p, text).as_deref() == Some("param")).count();
        arguments.is_none_or(|n| n == parameters).then_some(range)
    })
}

fn parameter_in(module: &Module, template: &Name, parameter: &Name) -> Option<Range<usize>> {
    let text = module.text.as_str();
    let declaration = module.declarations().find(|d| declares(d, text, &["template"], template).is_some())?;
    elements(&declaration).find_map(|p| declares(&p, text, &["param"], parameter))
}

fn definition_of(module: &Module, kind: DefinitionKind, name: &Name, range: Range<usize>) -> Option<Definition> {
    let selected = module.text.get(range.clone())?.to_owned();
    let buffer = Buffer::from_text(&module.text);
    let (from, to) = (buffer.position(range.start), buffer.position(range.end));
    let name = if name.0.is_empty() { name.1.clone() } else { format!("{{{}}}{}", name.0, name.1) };
    Some(Definition {
        kind,
        name,
        selected,
        location: module.location.clone(),
        start: range.start,
        end: range.end,
        line: from.line,
        column: from.col,
        end_line: to.line,
        end_column: to.col,
    })
}

/// Where what is named at `offset` of the stylesheet `text` (at `location`, empty for a text with no place) is declared.
pub fn definition(text: &str, location: &str, offset: usize, resolver: &Resolver) -> Result<Option<Definition>, String> {
    if text.len() > crate::analysis::MAX_ANALYSED_BYTES {
        return Err("the text is too large to analyse".to_owned());
    }
    let main = Module::new(location.to_owned(), text.to_owned());
    let Some((element, wanted)) = reference(&main, offset) else { return Ok(None) };
    match wanted {
        Wanted::Bound(name, range) => Ok(definition_of(&main, DefinitionKind::Variable, &name, range)),
        Wanted::Module(href) => {
            let (location, text) = read(&href, &main.location, resolver, &mut Budget::default())?;
            let module = Module::new(location, text);
            let root = elements(&module.document).next().and_then(|root| tag_name(&root));
            Ok(root.and_then(|(_, range)| definition_of(&module, DefinitionKind::Module, &(String::new(), href), range)))
        }
        Wanted::Declared(DefinitionKind::Variable, name) => {
            if let Some(range) = local_variable(&element, &main.text, &name) {
                return Ok(definition_of(&main, DefinitionKind::Variable, &name, range));
            }
            Ok(modules(main, resolver)
                .iter()
                .find_map(|m| declared_in(m, DefinitionKind::Variable, &name).and_then(|r| definition_of(m, DefinitionKind::Variable, &name, r))))
        }
        Wanted::Declared(kind, name) => {
            let all = modules(main, resolver);
            let found = all.iter().find_map(|m| declared_in(m, kind, &name).map(|r| (m, r)));
            // (A mode need not be declared: then the first rule in it says what it is.)
            let found = found.or_else(|| (kind == DefinitionKind::Mode).then(|| all.iter().find_map(|m| rule_in_mode(m, &name).map(|r| (m, r))))?);
            Ok(found.and_then(|(m, range)| definition_of(m, kind, &name, range)))
        }
        Wanted::Function(name, arguments) => {
            let all = modules(main, resolver);
            // (The function of as many parameters; with `=>` or a partial call the number differs, so then any of the name.)
            let found = [arguments, None].into_iter().find_map(|n| all.iter().find_map(|m| function_in(m, &name, n).map(|r| (m, r))));
            Ok(found.and_then(|(m, range)| definition_of(m, DefinitionKind::Function, &name, range)))
        }
        Wanted::Parameter { template, parameter } => Ok(modules(main, resolver)
            .iter()
            .find_map(|m| parameter_in(m, &template, &parameter).and_then(|r| definition_of(m, DefinitionKind::Variable, &parameter, r)))),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use xmlcraft_resolve::{Buffers, Environment, FileAccess, FixedClock, Policy};

    use super::*;

    struct Files(HashMap<String, Vec<u8>>);

    impl FileAccess for Files {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            self.0.get(path).cloned().ok_or_else(|| format!("{path}: no such file"))
        }
    }

    struct NoBuffers;

    impl Buffers for NoBuffers {
        fn text(&self, _: &str) -> Option<Arc<str>> {
            None
        }
    }

    fn resolver(files: &[(&str, &str)]) -> Resolver {
        let files = files.iter().map(|(path, text)| ((*path).to_owned(), text.as_bytes().to_vec())).collect();
        let env =
            Environment { buffers: Arc::new(NoBuffers), files: Arc::new(Files(files)), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
        Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[])
    }

    const HEAD: &str = "<xsl:stylesheet version=\"3.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\" xmlns:f=\"urn:f\">";

    fn sheet(body: &str) -> String {
        format!("{HEAD}\n{body}\n</xsl:stylesheet>")
    }

    /// The text of the sheet with `|` at the caret, the mark taken out.
    fn marked(body: &str) -> (String, usize) {
        let text = sheet(body);
        let at = text.find('|').expect("a caret mark");
        (text.replacen('|', "", 1), at)
    }

    /// What the place at the mark leads to: the kind, the name, and the line of the text that declares it (from there on).
    fn found(body: &str) -> Option<(&'static str, String, String)> {
        let (text, at) = marked(body);
        let definition = definition(&text, "/w/main.xsl", at, &resolver(&[])).expect("runs")?;
        assert_eq!(text.get(definition.start..definition.end), Some(definition.selected.as_str()));
        let line_start = text.get(..definition.start).and_then(|t| t.rfind('\n')).map_or(0, |i| i + 1);
        let line = text.get(line_start..).and_then(|t| t.lines().next()).unwrap_or_default().to_owned();
        Some((definition.kind.as_str(), definition.name, line))
    }

    fn check(body: &str, kind: &str, name: &str, declaring: &str) {
        let (got_kind, got_name, line) = found(body).unwrap_or_else(|| panic!("nothing found in {body}"));
        assert_eq!((got_kind, got_name.as_str()), (kind, name), "{body}");
        assert!(line.contains(declaring), "{body}: went to {line}, not {declaring}");
    }

    const DECLARATIONS: &str = "<xsl:variable name=\"g\" select=\"1\"/>
<xsl:key name=\"k\" match=\"item\" use=\"@id\"/>
<xsl:attribute-set name=\"s\"/>
<xsl:character-map name=\"c\"/>
<xsl:output name=\"out\" method=\"text\"/>
<xsl:mode name=\"declared\"/>
<xsl:function name=\"f:one\"><xsl:param name=\"a\"/></xsl:function>
<xsl:function name=\"f:one\"><xsl:param name=\"a\"/><xsl:param name=\"b\"/></xsl:function>
<xsl:template name=\"t\"><xsl:param name=\"p\"/></xsl:template>
<xsl:template match=\"item\" mode=\"declared other\"/>
";

    #[test]
    fn each_kind_of_name_leads_to_its_declaration() {
        let with = |use_: &str| format!("{DECLARATIONS}<xsl:template match=\"/\">{use_}</xsl:template>");
        check(&with("<xsl:call-template name=\"|t\"/>"), "template", "t", "<xsl:template name=\"t\"");
        check(&with("<xsl:call-template name=\"t\"><xsl:with-param name=\"p|\"/></xsl:call-template>"), "variable", "p", "<xsl:param name=\"p\"");
        check(&with("<xsl:value-of select=\"1 + $|g\"/>"), "variable", "g", "<xsl:variable name=\"g\"");
        check(&with("<o a=\"x{$g|}\"/>"), "variable", "g", "<xsl:variable name=\"g\"");
        check(&with("<xsl:value-of select=\"key('|k', 'a')\"/>"), "key", "k", "<xsl:key");
        check(&with("<o xsl:use-attribute-sets=\"|s\"/>"), "attribute_set", "s", "<xsl:attribute-set");
        check(&with("<xsl:element name=\"o\" use-attribute-sets=\"s|\"/>"), "attribute_set", "s", "<xsl:attribute-set");
        check(&with("<xsl:result-document format=\"o|ut\"/>"), "output", "out", "<xsl:output");
        check(&with("<xsl:apply-templates mode=\"dec|lared\"/>"), "mode", "declared", "<xsl:mode");
        // A mode that no `xsl:mode` declares: its first rule.
        check(&with("<xsl:apply-templates mode=\"oth|er\"/>"), "mode", "other", "mode=\"declared other\"");
        check(&with("<xsl:value-of select=\"f:o|ne(1)\"/>"), "function", "{urn:f}one", "<xsl:param name=\"a\"/></xsl:function>");
    }

    #[test]
    fn a_function_is_chosen_by_the_number_of_arguments() {
        let with = |call: &str| format!("{DECLARATIONS}<xsl:template match=\"/\"><xsl:value-of select=\"{call}\"/></xsl:template>");
        check(&with("f:o|ne(1, (2, 3))"), "function", "{urn:f}one", "<xsl:param name=\"b\"/>");
        let (_, _, line) = found(&with("f:o|ne('a,b')")).expect("found");
        assert!(!line.contains("name=\"b\""), "a comma in a string is not a second argument: {line}");
        check(&with("for-each(1, f:o|ne#2)"), "function", "{urn:f}one", "<xsl:param name=\"b\"/>");
    }

    #[test]
    fn a_variable_is_the_one_in_scope() {
        let body = "<xsl:variable name=\"v\" select=\"'global'\"/>
<xsl:template name=\"t\">
<xsl:param name=\"v\" select=\"'param'\"/>
<xsl:if test=\"1\">
<xsl:variable name=\"v\" select=\"concat($v|, 'inner')\"/>
</xsl:if>
</xsl:template>";
        // Its own select sees the one before it.
        check(body, "variable", "v", "<xsl:param name=\"v\"");
        let outside = body.replace("$v|", "$v").replace("</xsl:template>", "<xsl:value-of select=\"$|v\"/>\n</xsl:template>");
        check(&outside, "variable", "v", "<xsl:param name=\"v\"");
        let elsewhere = body
            .replace("$v|", "$v")
            .replace("</xsl:template>", "</xsl:template>\n<xsl:template match=\"/\"><xsl:value-of select=\"$|v\"/></xsl:template>");
        check(&elsewhere, "variable", "v", "'global'");
    }

    #[test]
    fn what_the_expression_binds_itself_is_found_in_it() {
        let body = "<xsl:variable name=\"x\" select=\"0\"/>
<xsl:template match=\"/\"><xsl:value-of select=\"for $x in (1, 2) return $|x\"/></xsl:template>";
        check(body, "variable", "x", "for $x in");
    }

    #[test]
    fn a_text_value_template_names_variables_too() {
        check(
            "<xsl:variable name=\"g\" select=\"1\"/>\n<xsl:template match=\"/\"><o xsl:expand-text=\"yes\">is {$|g}</o></xsl:template>",
            "variable",
            "g",
            "<xsl:variable",
        );
    }

    #[test]
    fn what_names_nothing_or_is_not_declared_has_no_definition() {
        for body in [
            "<xsl:template match=\"|item\"/>",
            "<xsl:template name=\"|t\"/>",
            "<xsl:template match=\"/\"><xsl:value-of select=\"cou|nt(1)\"/></xsl:template>",
            "<xsl:template match=\"/\"><xsl:call-template name=\"mis|sing\"/></xsl:template>",
            "<xsl:template match=\"/\"><xsl:value-of select=\"$no|ne\"/></xsl:template>",
            "<xsl:template match=\"/\"><xsl:apply-templates mode=\"#curr|ent\"/></xsl:template>",
            "|",
        ] {
            assert_eq!(found(body), None, "{body}");
        }
    }

    #[test]
    fn declarations_of_included_and_imported_modules_are_found() {
        let main = sheet("<xsl:import href=\"lib/a.xsl\"/>\n<xsl:template match=\"/\"><xsl:call-template name=\"deep\"/></xsl:template>");
        let a = sheet("<xsl:include href=\"b.xsl\"/>\n<xsl:include href=\"gone.xsl\"/>\n<xsl:include href=\"a.xsl\"/>");
        let b = sheet("<xsl:template name=\"deep\"/>");
        let files = resolver(&[("/w/lib/a.xsl", &a), ("/w/lib/b.xsl", &b)]);
        let at = main.find("\"deep\"").expect("the name") + 2;
        let found = definition(&main, "/w/main.xsl", at, &files).expect("runs").expect("found");
        assert_eq!((found.location.as_str(), found.selected.as_str(), found.line), ("/w/lib/b.xsl", "deep", 1));
        // The `href` itself leads to the module.
        let at = main.find("lib/a.xsl").expect("the href") + 1;
        let found = definition(&main, "/w/main.xsl", at, &files).expect("runs").expect("found");
        assert_eq!((found.kind.as_str(), found.location.as_str(), found.selected.as_str()), ("module", "/w/lib/a.xsl", "xsl:stylesheet"));
        // Without a place of its own, a relative `href` is not guessed.
        let error = definition(&main, "", at, &files).expect_err("no base");
        assert!(error.contains("save the stylesheet"), "{error}");
    }

    #[test]
    fn no_offset_of_any_text_panics() {
        let text = sheet(&format!(
            "{DECLARATIONS}<xsl:template match=\"/\"><o a=\"é{{$g}}日{{key('k', \"/>{{f:one(\" xsl:use-attribute-sets=\" s \"/></xsl:template><xsl:include href=\"\"/>"
        ));
        let files = resolver(&[]);
        for offset in 0..=text.len() {
            let _ = definition(&text, "/w/main.xsl", offset, &files);
        }
        for text in ["", "<", "<xsl:stylesheet", "<a b=\"", "<a b='$", "$x", "<a>{f:(</a>"] {
            for offset in 0..=text.len() {
                let _ = definition(text, "", offset, &files);
            }
        }
    }
}
