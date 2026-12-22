//! XSLT back-mapping: which instruction wrote each place of a result, and which source node it was working on.

use xmlcraft_query::{BackMapping, MappedEntry, MappedKind, Sources, XsltFile, XsltFiles, transform_from, transform_mapped};

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";

fn sheet(body: &str) -> String {
    format!("<xsl:stylesheet version=\"3.0\" xmlns:xsl=\"{XSL}\">\n{body}\n</xsl:stylesheet>\n")
}

fn map(xml: &str, xslt: &str) -> BackMapping {
    let mapping = transform_mapped(xml, xslt, &[], &Sources::default(), usize::MAX).expect("transforms");
    // Mapping changes nothing of the result.
    let plain = transform_from(xml, xslt, &[], &Sources::default()).expect("transforms plainly");
    assert_eq!(mapping.result, plain, "the result is that of a plain run");
    check(&mapping, xml);
    mapping
}

/// What holds of every mapping: the places are inside the texts, the entries are in the order of the text.
fn check(mapping: &BackMapping, xml: &str) {
    let mut start = 0;
    for e in &mapping.entries {
        assert!(mapping.result.text.get(e.output.clone()).is_some(), "{e:?}");
        assert!(e.output.start >= start, "in order: {e:?}");
        start = e.output.start;
        if let Some(s) = &e.source {
            assert!(xml.get(s.clone()).is_some(), "{e:?}");
        }
        if let Some(i) = e.instruction {
            let instruction = &mapping.instructions[i];
            if let Some(module) = instruction.module {
                let text = &mapping.modules[module].text;
                assert!(text.get(instruction.element.clone()).is_some_and(|t| t.starts_with('<') && t.ends_with('>')), "{instruction:?}");
            }
        }
    }
}

/// An entry said shortly: the output text, the instruction's label and the source text.
fn said<'a>(mapping: &'a BackMapping, xml: &'a str, e: &MappedEntry) -> (&'a str, &'a str, &'a str) {
    let out = &mapping.result.text[e.output.clone()];
    let label = e.instruction.map_or("?", |i| mapping.instructions[i].label.as_str());
    let source = e.source.as_ref().map_or("?", |s| &xml[s.clone()]);
    (out, label, source)
}

fn all<'a>(mapping: &'a BackMapping, xml: &'a str) -> Vec<(&'a str, &'a str, &'a str)> {
    mapping.entries.iter().map(|e| said(mapping, xml, e)).collect()
}

/// The entries of the kind whose output is `out`.
fn entry<'a>(mapping: &'a BackMapping, out: &str, kind: MappedKind) -> Vec<&'a MappedEntry> {
    mapping.entries.iter().filter(|e| e.kind == kind && &mapping.result.text[e.output.clone()] == out).collect()
}

const LIST: &str = "<list><item n=\"1\">apple</item><item n=\"2\">pear</item></list>";

#[test]
fn literal_elements_value_of_and_attributes_say_their_instruction_and_source() {
    let xslt = sheet(
        "<xsl:template match=\"/list\">\n<ul><xsl:apply-templates/></ul>\n</xsl:template>\n\
         <xsl:template match=\"item\">\n<li id=\"i{@n}\"><xsl:value-of select=\".\"/></li>\n</xsl:template>",
    );
    let mapping = map(LIST, &xslt);
    assert_eq!(mapping.result.text, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ul><li id=\"i1\">apple</li><li id=\"i2\">pear</li></ul>");
    let first = "<item n=\"1\">apple</item>";
    let second = "<item n=\"2\">pear</item>";
    assert_eq!(
        all(&mapping, LIST),
        [
            ("<ul><li id=\"i1\">apple</li><li id=\"i2\">pear</li></ul>", "<ul>", LIST),
            ("<li id=\"i1\">apple</li>", "<li>", first),
            ("id=\"i1\"", "<li>", first),
            ("apple", "xsl:value-of select=\".\"", first),
            ("<li id=\"i2\">pear</li>", "<li>", second),
            ("id=\"i2\"", "<li>", second),
            ("pear", "xsl:value-of select=\".\"", second),
        ]
    );
    assert!(mapping.unmapped.is_empty() && !mapping.truncated, "{:?}", mapping.unmapped);
    // The same instruction wrote two places.
    let value = entry(&mapping, "apple", MappedKind::Text)[0].instruction;
    assert_eq!(entry(&mapping, "pear", MappedKind::Text)[0].instruction, value);
}

#[test]
fn for_each_named_templates_modes_and_text_content() {
    let xslt = sheet(
        "<xsl:template match=\"/\">\n<r><xsl:for-each select=\"list/item\"><x>[<xsl:call-template name=\"n\"/>]</x></xsl:for-each>\n\
         <xsl:apply-templates select=\"list/item\" mode=\"m\"/></r>\n</xsl:template>\n\
         <xsl:template name=\"n\"><xsl:value-of select=\"@n\"/></xsl:template>\n\
         <xsl:template match=\"item\" mode=\"m\"><m/></xsl:template>",
    );
    let mapping = map(LIST, &xslt);
    let first = "<item n=\"1\">apple</item>";
    let second = "<item n=\"2\">pear</item>";
    let found = all(&mapping, LIST);
    assert!(found.contains(&("<x>[1]</x>", "<x>", first)), "{found:#?}");
    assert!(found.contains(&("<x>[2]</x>", "<x>", second)));
    // The text in the content of `x` is its own; the number is the `value-of`'s, for the node the named template was called with.
    assert!(found.contains(&("[", "<x>", "?")) || found.contains(&("[", "<x>", first)), "{found:#?}");
    assert!(found.contains(&("1", "xsl:value-of select=\"@n\"", first)));
    assert!(found.contains(&("2", "xsl:value-of select=\"@n\"", second)));
    assert_eq!(found.iter().filter(|(o, i, _)| *o == "<m/>" && *i == "<m>").count(), 2, "{found:#?}");
}

#[test]
fn a_text_merged_from_several_instructions_is_split() {
    let xml = "<p><a>one</a><b>two</b></p>";
    let xslt = sheet(
        "<xsl:template match=\"/p\"><t><xsl:value-of select=\"a\"/><xsl:text> &amp; </xsl:text><xsl:value-of select=\"b\"/></t></xsl:template>",
    );
    let mapping = map(xml, &xslt);
    assert_eq!(mapping.result.text, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<t>one &amp; two</t>");
    let texts: Vec<_> = mapping.entries.iter().filter(|e| e.kind == MappedKind::Text).map(|e| said(&mapping, xml, e)).collect();
    assert_eq!(texts, [("one", "xsl:value-of select=\"a\"", xml), (" &amp; ", "xsl:text", xml), ("two", "xsl:value-of select=\"b\"", xml)]);
}

#[test]
fn copies_of_source_nodes_say_their_own_place() {
    let xml = "<r><keep a=\"1\"><deep>x</deep></keep><other/></r>";
    let xslt = sheet(
        "<xsl:template match=\"/r\"><o>\n<xsl:copy-of select=\"keep\"/>\n<s><xsl:sequence select=\"other\"/></s>\n\
         <xsl:for-each select=\"keep\"><xsl:copy><y/></xsl:copy></xsl:for-each>\n</o></xsl:template>",
    );
    let mapping = map(xml, &xslt);
    let found = all(&mapping, xml);
    let keep = "<keep a=\"1\"><deep>x</deep></keep>";
    assert!(found.contains(&(keep, "xsl:copy-of select=\"keep\"", keep)), "{found:#?}");
    assert!(found.contains(&("<deep>x</deep>", "xsl:copy-of select=\"keep\"", "<deep>x</deep>")));
    assert!(found.contains(&("a=\"1\"", "xsl:copy-of select=\"keep\"", "a=\"1\"")));
    assert!(found.contains(&("x", "xsl:copy-of select=\"keep\"", "x")));
    // A node selected by `xsl:sequence` is its own, though it is copied when `s` is built.
    assert!(found.contains(&("<other/>", "xsl:sequence select=\"other\"", "<other/>")), "{found:#?}");
    // `xsl:copy` writes a new `keep`: from the `keep` it works on.
    let copy = found.iter().find(|(o, i, _)| o.starts_with("<keep><y/>") && *i == "xsl:copy");
    assert_eq!(copy.map(|c| c.2), Some(keep), "{found:#?}");
}

#[test]
fn an_identity_transformation_leads_each_node_to_its_own_original() {
    let xml = "<r a=\"1\"><i>x</i><!--c--><?p q?></r>";
    let xslt = sheet("<xsl:template match=\"@*|node()\"><xsl:copy><xsl:apply-templates select=\"@*|node()\"/></xsl:copy></xsl:template>");
    let mapping = map(xml, &xslt);
    let found = all(&mapping, xml);
    for (out, source) in [(xml, xml), ("a=\"1\"", "a=\"1\""), ("<i>x</i>", "<i>x</i>"), ("x", "x"), ("<!--c-->", "<!--c-->"), ("<?p q?>", "<?p q?>")]
    {
        assert!(found.contains(&(out, "xsl:copy", source)), "{out}: {found:#?}");
    }
}

#[test]
fn a_function_has_no_context_node_so_no_source_is_claimed() {
    let xml = "<r><i>x</i></r>";
    let xslt = sheet(
        "<xsl:function name=\"f:wrap\" xmlns:f=\"urn:f\"><xsl:param name=\"v\"/><w><xsl:value-of select=\"$v\"/></w></xsl:function>\n\
         <xsl:template match=\"r\"><o xmlns:f=\"urn:f\"><xsl:sequence select=\"f:wrap(i)\"/></o></xsl:template>",
    );
    let mapping = map(xml, &xslt);
    let w: Vec<_> =
        mapping.entries.iter().filter(|e| e.kind == MappedKind::Element && mapping.result.text[e.output.clone()].starts_with("<w")).collect();
    assert_eq!(w.len(), 1, "{mapping:#?}");
    assert_eq!(said(&mapping, xml, w[0]).1, "<w>");
    assert_eq!(w[0].source, None, "there is no context item in a function");
}

#[test]
fn a_result_nested_deeper_than_the_reader_nests_is_not_mapped_wrongly() {
    let xslt = sheet(
        "<xsl:template match=\"r\"><xsl:call-template name=\"nest\"><xsl:with-param name=\"n\" select=\"xs:integer(@depth)\"/></xsl:call-template></xsl:template>\n\
         <xsl:template name=\"nest\"><xsl:param name=\"n\"/><e><xsl:if test=\"$n gt 1\"><xsl:call-template name=\"nest\"><xsl:with-param name=\"n\" select=\"$n - 1\"/></xsl:call-template></xsl:if>t</e></xsl:template>",
    )
    .replace("<xsl:stylesheet ", "<xsl:stylesheet xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" ");
    let shallow = map("<r depth=\"900\"/>", &xslt);
    assert_eq!(shallow.entries.iter().filter(|e| e.kind == MappedKind::Element).count(), 900, "{:?}", shallow.unmapped);
    let deep = map("<r depth=\"1100\"/>", &xslt);
    assert!(deep.result.text.ends_with("t</e>"));
    assert!(deep.entries.is_empty(), "{:?}", deep.entries.first());
    assert!(deep.unmapped.iter().any(|note| note.contains("nested too deeply")), "{:?}", deep.unmapped);
}

#[test]
fn an_html_result_the_reader_restructures_is_never_attributed_wrongly() {
    // A `p` in a `p`: the HTML reader closes the outer one, so what was written inside is read as a sibling.
    let xslt = sheet(
        "<xsl:output method=\"html\" indent=\"no\"/>\n\
         <xsl:template match=\"r\"><html><body><p><p>inner</p></p><xsl:for-each select=\"x\"><p>second</p></xsl:for-each></body></html></xsl:template>",
    );
    let mapping = map("<r><x/></r>", &xslt);
    let text = &mapping.result.text;
    assert!(text.contains("<p><p>inner</p></p>"), "{text}");
    for entry in &mapping.entries {
        let written = &text[entry.output.clone()];
        let from_x = entry.source.as_ref().is_some_and(|s| &"<r><x/></r>"[s.clone()] == "<x/>");
        assert!(!(from_x && written.contains("inner")), "{written:?} is not from the x element");
    }
    assert!(!mapping.unmapped.is_empty(), "it says that not all is mapped");
}

#[test]
fn a_processing_instruction_in_an_html_result_does_not_stop_the_mapping() {
    let xslt = sheet(
        "<xsl:output method=\"html\" indent=\"no\"/>\n\
         <xsl:template match=\"r\"><html><body><xsl:processing-instruction name=\"p\">q</xsl:processing-instruction><p>after</p></body></html></xsl:template>",
    );
    let mapping = map("<r/>", &xslt);
    let text = &mapping.result.text;
    assert!(mapping.entries.iter().any(|e| e.kind == MappedKind::Element && &text[e.output.clone()] == "<p>after</p>"), "{mapping:#?}");
}

#[test]
fn a_temporary_tree_leads_back_to_the_source() {
    let xml = "<r><v>7</v></r>";
    let xslt = sheet(
        "<xsl:template match=\"/r\">\n<xsl:variable name=\"t\"><i><xsl:value-of select=\"v\"/></i></xsl:variable>\n\
         <o><xsl:for-each select=\"$t/i\"><j><xsl:value-of select=\".\"/></j></xsl:for-each>\n<xsl:copy-of select=\"$t\"/></o></xsl:template>",
    );
    let mapping = map(xml, &xslt);
    let j = entry(&mapping, "<j>7</j>", MappedKind::Element);
    assert_eq!(j.len(), 1);
    assert!(j[0].indirect, "found through the temporary tree");
    assert_eq!(j[0].source.clone().map(|s| &xml[s]), Some(xml));
    // The copy keeps who built the node.
    let i = entry(&mapping, "<i>7</i>", MappedKind::Element);
    assert_eq!(i.len(), 1);
    assert_eq!(said(&mapping, xml, i[0]).1, "<i>");
}

#[test]
fn attributes_from_xsl_attribute_and_attribute_sets() {
    let xml = "<r x=\"q\"/>";
    let xslt = sheet(
        "<xsl:attribute-set name=\"s\"><xsl:attribute name=\"class\" select=\"'c'\"/></xsl:attribute-set>\n\
         <xsl:template match=\"r\"><o xsl:use-attribute-sets=\"s\"><xsl:attribute name=\"y\" select=\"@x\"/></o></xsl:template>",
    );
    let mapping = map(xml, &xslt);
    let found = all(&mapping, xml);
    assert!(found.contains(&("y=\"q\"", "xsl:attribute name=\"y\"", xml)), "{found:#?}");
    assert!(found.contains(&("<o class=\"c\" y=\"q\"/>", "<o>", xml)), "{found:#?}");
    assert!(found.iter().any(|(o, i, _)| *o == "class=\"c\"" && *i == "xsl:attribute name=\"class\""), "{found:#?}");
}

#[test]
fn the_built_in_rules_are_said_as_built_in() {
    let xml = "<a><b>text</b></a>";
    let mapping = map(xml, &sheet("<xsl:template match=\"nothing\"/>"));
    let text = entry(&mapping, "text", MappedKind::Text);
    assert_eq!(text.len(), 1, "{mapping:#?}");
    let instruction = &mapping.instructions[text[0].instruction.expect("known")];
    assert!(instruction.builtin);
    assert_eq!(text[0].source.clone().map(|s| &xml[s]), Some("text"));
}

struct Modules(Vec<(&'static str, String)>);

impl XsltFiles for Modules {
    fn read(&self, href: &str, _base: &str) -> Result<XsltFile, String> {
        self.0
            .iter()
            .find(|(name, _)| *name == href)
            .map(|(name, text)| XsltFile { location: (*name).to_owned(), bytes: text.clone().into_bytes() })
            .ok_or_else(|| "no such module".to_owned())
    }
}

#[test]
fn instructions_of_imported_modules_say_their_module() {
    let library = sheet("<xsl:template match=\"item\"><li><xsl:value-of select=\"@n\"/></li></xsl:template>");
    let main = sheet("<xsl:import href=\"lib.xsl\"/>\n<xsl:template match=\"/list\"><ul><xsl:apply-templates/></ul></xsl:template>");
    let sources = Sources {
        stylesheet: "main.xsl".to_owned(),
        document: String::new(),
        files: Some(std::sync::Arc::new(Modules(vec![("lib.xsl", library.clone())]))),
    };
    let mapping = transform_mapped(LIST, &main, &[], &sources, usize::MAX).expect("transforms");
    check(&mapping, LIST);
    assert_eq!(mapping.modules.len(), 2);
    assert_eq!(mapping.modules[1].location, "lib.xsl");
    let li = entry(&mapping, "<li>1</li>", MappedKind::Element);
    assert_eq!(li.len(), 1);
    let instruction = &mapping.instructions[li[0].instruction.expect("known")];
    assert_eq!((instruction.module, instruction.label.as_str()), (Some(1), "<li>"));
    assert_eq!(&mapping.modules[1].text[instruction.start_tag.clone()], "<li>");
    let ul = entry(&mapping, "<ul><li>1</li><li>2</li></ul>", MappedKind::Element);
    assert_eq!(mapping.instructions[ul[0].instruction.expect("known")].module, Some(0));
}

#[test]
fn text_at_the_top_of_a_result_is_mapped_after_the_declaration() {
    let xslt = sheet("<xsl:template match=\"/list\"><xsl:value-of select=\"item[1]\"/><br/></xsl:template>");
    let mapping = map(LIST, &xslt);
    assert!(mapping.unmapped.is_empty(), "{mapping:#?}");
    assert_eq!(entry(&mapping, "apple", MappedKind::Text).len(), 1, "{mapping:#?}");
    // And after the doctype of an HTML result.
    let xslt = sheet(
        "<xsl:output method=\"html\" doctype-system=\"about:legacy-compat\"/>\n\
         <xsl:template match=\"/list\"><xsl:value-of select=\"item[1]\"/></xsl:template>",
    );
    let mapping = map(LIST, &xslt);
    assert!(mapping.result.text.starts_with("<!DOCTYPE"), "{}", mapping.result.text);
    assert_eq!(entry(&mapping, "apple", MappedKind::Text).len(), 1, "{mapping:#?}");
}

#[test]
fn html_output_is_mapped() {
    let xslt = sheet(
        "<xsl:output method=\"html\"/>\n<xsl:template match=\"/list\"><html><head><title>t</title></head>\
         <body><!--c--><xsl:comment select=\"'made'\"/><br/><xsl:for-each select=\"item\"><p class=\"{@n}\">a &lt; <xsl:value-of select=\".\"/></p></xsl:for-each>\
         <table><tr><td>cell</td></tr></table><ul><li>one</li><li>two</li></ul><img src=\"a.png\"/><script>if (1 &lt; 2) x();</script><p>end</p></body></html></xsl:template>",
    );
    let mapping = map(LIST, &xslt);
    assert!(mapping.unmapped.is_empty(), "{:?}\n{}", mapping.unmapped, mapping.result.text);
    assert!(mapping.result.text.contains("Content-Type"), "the meta element the serializer adds: {}", mapping.result.text);
    let found = all(&mapping, LIST);
    let first = "<item n=\"1\">apple</item>";
    assert!(found.contains(&("<p class=\"1\">a &lt; apple</p>", "<p>", first)), "{found:#?}\n{}", mapping.result.text);
    assert!(found.contains(&("class=\"1\"", "<p>", first)), "{found:#?}");
    assert!(found.contains(&("apple", "xsl:value-of select=\".\"", first)), "{found:#?}");
    assert!(found.contains(&("a &lt; ", "<p>", first)), "{found:#?}");
    assert!(found.iter().any(|(o, i, _)| *o == "<!--made-->" && i.starts_with("xsl:comment")), "{found:#?}");
    assert!(found.iter().any(|(o, i, _)| *o == "<br>" && *i == "<br>"), "{found:#?}");
    for written in ["<td>cell</td>", "<li>two</li>", "<p>end</p>"] {
        assert!(found.iter().any(|(o, _, _)| *o == written), "{written}: {found:#?}\n{}", mapping.result.text);
    }
}

#[test]
fn text_output_is_mapped_by_its_offsets() {
    let xslt = sheet(
        "<xsl:output method=\"text\"/>\n<xsl:template match=\"/list\"><xsl:for-each select=\"item\">\
         <xsl:value-of select=\".\"/><xsl:text>;</xsl:text></xsl:for-each></xsl:template>",
    );
    let mapping = map(LIST, &xslt);
    assert_eq!(mapping.result.text, "apple;pear;");
    assert_eq!(
        all(&mapping, LIST),
        [
            ("apple", "xsl:value-of select=\".\"", "<item n=\"1\">apple</item>"),
            (";", "xsl:text", "<item n=\"1\">apple</item>"),
            ("pear", "xsl:value-of select=\".\"", "<item n=\"2\">pear</item>"),
            (";", "xsl:text", "<item n=\"2\">pear</item>"),
        ]
    );
}

#[test]
fn the_reverse_from_the_stylesheet_and_from_the_source() {
    let xml = "<list>\n  <item n=\"1\"><name>apple</name></item>\n  <item n=\"2\"><name>pear</name></item>\n</list>";
    let xslt = sheet(
        "<xsl:template match=\"/list\">\n<ul><xsl:apply-templates/></ul>\n</xsl:template>\n\
         <xsl:template match=\"item\">\n<li><xsl:value-of select=\"name\"/></li>\n</xsl:template>",
    );
    let mapping = map(xml, &xslt);
    let text = |k: &usize| &mapping.result.text[mapping.entries[*k].output.clone()];
    // From the stylesheet: the `<li>` element and what is in it wrote the two items.
    let offset = xslt.find("<li>").expect("li") + 2;
    let (element, entries) = mapping.written_by(0, offset).expect("an element");
    assert!(xslt[element].starts_with("<li>"));
    assert_eq!(entries.iter().map(text).collect::<Vec<_>>(), ["<li>apple</li>", "apple", "<li>pear</li>", "pear"]);
    // From the source: the second item.
    let offset = xml.find("n=\"2\"").expect("attribute");
    let tree = xmlcraft_syntax::parse(xml).syntax();
    let (node, entries) = mapping.written_from(&tree, offset).expect("something was written from it");
    assert_eq!(&xml[node], "<item n=\"2\"><name>pear</name></item>", "the attribute wrote nothing itself: its element did");
    assert_eq!(entries.iter().map(text).collect::<Vec<_>>(), ["<li>pear</li>", "pear"]);
    // The innermost entry at a place of the result.
    let at = mapping.result.text.find("pear").expect("pear") + 1;
    let k = mapping.entry_at(at).expect("an entry");
    assert_eq!(text(&k), "pear");
    assert_eq!(mapping.entry_at(0), None, "the declaration was written by no instruction");
}

#[test]
fn character_maps_and_result_documents_are_said_not_to_be_mapped() {
    let xslt = sheet(
        "<xsl:output use-character-maps=\"m\"/>\n<xsl:character-map name=\"m\"><xsl:output-character character=\"a\" string=\"&lt;A/>\"/></xsl:character-map>\n\
         <xsl:template match=\"/\"><o>a</o></xsl:template>",
    );
    let mapping = map(LIST, &xslt);
    assert!(mapping.entries.is_empty());
    assert!(mapping.unmapped.iter().any(|u| u.contains("character maps")), "{:?}", mapping.unmapped);
}

#[test]
fn the_entries_are_capped() {
    let xml = format!("<r>{}</r>", "<i/>".repeat(100));
    let xslt = sheet("<xsl:template match=\"/r\"><o><xsl:for-each select=\"i\"><p/></xsl:for-each></o></xsl:template>");
    let mapping = transform_mapped(&xml, &xslt, &[], &Sources::default(), 10).expect("transforms");
    assert_eq!(mapping.entries.len(), 10);
    assert!(mapping.truncated);
}

#[test]
fn a_run_that_fails_says_why() {
    let xslt = sheet("<xsl:template match=\"/\"><xsl:message terminate=\"yes\">stop here</xsl:message></xsl:template>");
    let error = transform_mapped(LIST, &xslt, &[], &Sources::default(), 10).expect_err("terminated");
    assert!(error.message.contains("stop here"), "{error}");
    assert!(transform_mapped("<a", &xslt, &[], &Sources::default(), 10).is_err());
}

#[test]
fn try_catch_and_break_do_not_leave_instructions_running() {
    let xml = "<r><i>1</i><i>2</i></r>";
    let xslt = sheet(
        "<xsl:template match=\"/r\"><o>\n<xsl:try><a><xsl:value-of select=\"error()\"/></a><xsl:catch>caught</xsl:catch></xsl:try>\n\
         <xsl:iterate select=\"i\"><b/><xsl:if test=\". = 2\"><xsl:break/></xsl:if></xsl:iterate>\n<c>after</c></o></xsl:template>",
    );
    let mapping = map(xml, &xslt);
    let found = all(&mapping, xml);
    // Text after the failed try and the broken loop is not said to be theirs.
    for (out, label, _) in &found {
        if out.contains("caught") && !out.starts_with('<') {
            assert!(!label.starts_with("xsl:value-of") && *label != "<a>", "{found:#?}");
        }
    }
    assert!(found.contains(&("after", "<c>", "?")) || found.iter().any(|(o, l, _)| *o == "after" && *l == "<c>"), "{found:#?}");
}
