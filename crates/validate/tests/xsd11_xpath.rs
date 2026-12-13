//! XSD 1.1 type alternatives, inheritable attributes, assertion facets and `xs:assert`, validated with a stand-in XPath engine that
//! reads a tiny language of its own (so these tests check what the validator gives the engine and does with its answers, not XPath).
//!
//! The stand-in's expressions:
//! - `attr NAME = VALUE`: the root element has the attribute NAME with the value VALUE.
//! - `children N`: the root element has N element children.
//! - `child-typed TYPE`: the first element child's typed value is one value of the built-in TYPE.
//! - `attr-typed NAME TYPE`: the attribute NAME of the root has a typed value of TYPE.
//! - `root-untyped`: the root element is untyped.
//! - `text T`: the text of the root element's first child (a text node) is T.
//! - `value lt N`: `$value` is one value less than N.
//! - `default NS`: the expression's default element namespace is NS.
//! - `budget`: the evaluation runs out of budget.
//! - `spend-run`: charge the validation run all it may take; true unless that was already done.
//! - `bad`: a static error.

use std::sync::Arc;

use xmlcraft_syntax::{Code, Severity, parse};
use xmlcraft_validate::validate_against_schema;
use xmlcraft_xsd::xdm::{AssertionHost, Tree, TreeNode, Truth, Typed, TypedAtomic, XPathExpression, XPathHost};
use xmlcraft_xsd::{NoLoader, XsdVersion, assemble_with, load_with};

#[derive(Debug)]
struct StandIn;

fn truth(b: bool) -> Truth {
    if b { Truth::True } else { Truth::False }
}

fn value_lt(test: &str, value: &[TypedAtomic]) -> Option<Truth> {
    let n: i64 = test.strip_prefix("value lt ")?.parse().ok()?;
    Some(match value {
        [one] => truth(one.lexical.parse::<i64>().is_ok_and(|v| v < n)),
        _ => Truth::False,
    })
}

impl AssertionHost for StandIn {
    fn assertion(&self, expression: &XPathExpression, value: &[TypedAtomic]) -> Truth {
        if expression.test == "budget" {
            return Truth::NotChecked("over budget".to_owned());
        }
        value_lt(&expression.test, value).unwrap_or(Truth::False)
    }
}

impl XPathHost for StandIn {
    fn compile(&self, expression: &XPathExpression) -> Result<(), String> {
        if expression.test == "bad" { Err("XPST0003: not an expression".to_owned()) } else { Ok(()) }
    }

    fn evaluate(&self, expression: &XPathExpression, tree: &Tree, value: &[TypedAtomic]) -> Truth {
        let test = expression.test.as_str();
        if test == "spend-run" {
            use xmlcraft_xsd::xdm::{MAX_STEPS_PER_RUN, charge_run, run_is_spent};
            charge_run(MAX_STEPS_PER_RUN, 0);
            return truth(!run_is_spent());
        }
        if test == "budget" {
            return Truth::NotChecked("over budget".to_owned());
        }
        if let Some(t) = value_lt(test, value) {
            return t;
        }
        let Some(TreeNode::Element { attributes, typed, children, .. }) = tree.nodes.first() else { return Truth::False };
        let elements: Vec<&TreeNode> = children.iter().filter_map(|&c| tree.nodes.get(c)).filter(|n| matches!(n, TreeNode::Element { .. })).collect();
        let words: Vec<&str> = test.split(' ').collect();
        match words.as_slice() {
            ["attr", name, "=", value] => truth(attributes.iter().any(|a| a.name.local == *name && a.value == *value)),
            ["children", n] => truth(n.parse::<usize>().is_ok_and(|n| elements.len() == n)),
            ["child-typed", ty] => truth(matches!(
                elements.first(),
                Some(TreeNode::Element { typed: Typed::Atomics(v), .. }) if v.len() == 1 && v.first().is_some_and(|a| a.type_name == *ty)
            )),
            ["attr-typed", name, ty] => truth(
                attributes
                    .iter()
                    .any(|a| a.name.local == *name && matches!(&a.typed, Typed::Atomics(v) if v.first().is_some_and(|x| x.type_name == *ty))),
            ),
            ["root-untyped"] => truth(*typed == Typed::Untyped),
            ["default", ns] => truth(expression.default_element_namespace.as_deref() == Some(*ns)),
            ["text", t] => truth(matches!(children.first().and_then(|&c| tree.nodes.get(c)), Some(TreeNode::Text(s)) if s == t)),
            _ => Truth::False,
        }
    }
}

fn schema(body: &str) -> String {
    format!(
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:t=\"urn:t\" targetNamespace=\"urn:t\" elementFormDefault=\"qualified\">{body}</xs:schema>"
    )
}

fn host() -> Option<Arc<dyn XPathHost>> {
    Some(Arc::new(StandIn))
}

fn schema_errors_with(text: &str, xpath: Option<Arc<dyn XPathHost>>) -> Vec<Code> {
    let documents = load_with(text, "/s/r.xsd", &mut NoLoader, Some(XsdVersion::V1_1));
    let assembly = assemble_with(&documents, xpath);
    documents
        .diagnostics
        .iter()
        .chain(&assembly.diagnostics)
        .filter(|d| d.diagnostic.severity() == Severity::Error)
        .map(|d| d.diagnostic.code)
        .collect()
}

fn schema_errors(text: &str) -> Vec<Code> {
    schema_errors_with(text, host())
}

fn check_with(text: &str, xml: &str, xpath: Option<Arc<dyn XPathHost>>) -> Vec<Code> {
    assert_eq!(schema_errors_with(text, xpath.clone()), [], "the schema is valid");
    let assembly = assemble_with(&load_with(text, "/s/r.xsd", &mut NoLoader, Some(XsdVersion::V1_1)), xpath);
    let parsed = parse(xml);
    validate_against_schema(&parsed.syntax(), &assembly.schema).into_iter().map(|d| d.code).collect()
}

fn check(text: &str, xml: &str) -> Vec<Code> {
    check_with(text, xml, host())
}

/// An element `m` whose type an alternative picks: `t:int` (integer content) when `kind="int"`, xs:error when `kind="bad"`, else the
/// declared type (string content).
fn alternatives() -> String {
    schema(
        r#"<xs:complexType name="str"><xs:simpleContent><xs:extension base="xs:anySimpleType">
             <xs:attribute name="kind"/><xs:attribute name="lang" inheritable="true"/></xs:extension></xs:simpleContent></xs:complexType>
           <xs:complexType name="int"><xs:simpleContent><xs:restriction base="t:str"><xs:simpleType><xs:restriction base="xs:integer"/></xs:simpleType>
             </xs:restriction></xs:simpleContent></xs:complexType>
           <xs:element name="m" type="t:str">
             <xs:alternative test="attr kind = int" type="t:int"/>
             <xs:alternative test="attr kind = bad" type="xs:error"/>
             <xs:alternative test="attr lang = de" type="t:int"/>
           </xs:element>
           <xs:element name="list"><xs:complexType><xs:sequence><xs:element ref="t:m" maxOccurs="unbounded"/></xs:sequence>
             <xs:attribute name="lang" inheritable="true"/><xs:attribute name="other"/></xs:complexType></xs:element>"#,
    )
}

#[test]
fn an_alternative_selects_the_type_by_the_attributes() {
    let s = alternatives();
    assert_eq!(check(&s, r#"<m xmlns="urn:t" kind="str">x</m>"#), []);
    assert_eq!(check(&s, r#"<m xmlns="urn:t" kind="int">12</m>"#), []);
    assert_eq!(check(&s, r#"<m xmlns="urn:t" kind="int">x</m>"#), [Code::CvcInvalidValue]);
    assert_eq!(check(&s, r#"<m xmlns="urn:t" kind="bad">x</m>"#), [Code::CvcErrorType]);
    // xsi:type must be derived from the selected type, not only from the declared one.
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
    assert_eq!(check(&s, &format!(r#"<m xmlns="urn:t" xmlns:t="urn:t" {xsi} xsi:type="t:int">12</m>"#)), []);
    assert_ne!(check(&s, &format!(r#"<m xmlns="urn:t" xmlns:t="urn:t" {xsi} kind="int" xsi:type="t:str">x</m>"#)), []);
}

#[test]
fn inheritable_attributes_of_the_ancestors_are_seen_by_an_alternative() {
    let s = alternatives();
    assert_eq!(check(&s, r#"<list xmlns="urn:t" lang="de"><m>12</m></list>"#), []);
    assert_eq!(check(&s, r#"<list xmlns="urn:t" lang="de"><m>x</m></list>"#), [Code::CvcInvalidValue]);
    // The element's own attribute wins over the inherited one; an attribute that is not inheritable is not inherited.
    assert_eq!(check(&s, r#"<list xmlns="urn:t" lang="de"><m lang="en">x</m></list>"#), []);
    assert_eq!(check(&s, r#"<list xmlns="urn:t" other="de"><m>x</m></list>"#), []);
}

#[test]
fn what_cannot_be_decided_is_not_checked_never_valid() {
    let s = schema(
        r#"<xs:element name="m"><xs:alternative test="budget" type="xs:string"/></xs:element>
           <xs:simpleType name="small"><xs:restriction base="xs:integer"><xs:assertion test="budget"/></xs:restriction></xs:simpleType>
           <xs:element name="n" type="t:small"/>
           <xs:element name="o"><xs:complexType><xs:assert test="budget"/></xs:complexType></xs:element>"#,
    );
    assert_eq!(check(&s, r#"<m xmlns="urn:t">x</m>"#), [Code::CvcNotChecked]);
    assert_eq!(check(&s, r#"<n xmlns="urn:t">1</n>"#), [Code::CvcNotChecked]);
    assert_eq!(check(&s, r#"<o xmlns="urn:t"/>"#), [Code::CvcNotChecked]);
    // Without an engine nothing is decided either.
    let small = schema(
        r#"<xs:simpleType name="small"><xs:restriction base="xs:integer"><xs:assertion test="value lt 10"/></xs:restriction></xs:simpleType><xs:element name="n" type="t:small"/>"#,
    );
    assert_eq!(check_with(&small, r#"<n xmlns="urn:t">1</n>"#, None), [Code::CvcNotChecked]);
    assert_eq!(check_with(&alternatives(), r#"<m xmlns="urn:t" kind="int">12</m>"#, None), [Code::CvcNotChecked]);
}

#[test]
fn an_assertion_facet_checks_the_typed_value() {
    let s = schema(
        r#"<xs:simpleType name="small"><xs:restriction base="xs:integer"><xs:assertion test="value lt 10"/></xs:restriction></xs:simpleType>
           <xs:simpleType name="smaller"><xs:restriction base="t:small"><xs:assertion test="value lt 5"/></xs:restriction></xs:simpleType>
           <xs:element name="n" type="t:small"/><xs:element name="o" type="t:smaller"/>
           <xs:element name="a"><xs:complexType><xs:attribute name="v" type="t:small"/></xs:complexType></xs:element>"#,
    );
    assert_eq!(check(&s, r#"<n xmlns="urn:t">7</n>"#), []);
    assert_eq!(check(&s, r#"<n xmlns="urn:t">12</n>"#), [Code::CvcInvalidValue]);
    // The assertions of the base are checked too.
    assert_eq!(check(&s, r#"<o xmlns="urn:t">7</o>"#), [Code::CvcInvalidValue]);
    assert_eq!(check(&s, r#"<o xmlns="urn:t">3</o>"#), []);
    assert_eq!(check(&s, r#"<a xmlns="urn:t" v="12"/>"#), [Code::CvcInvalidValue]);
}

#[test]
fn an_assert_sees_the_subtree_with_its_typed_values() {
    let s = schema(
        r#"<xs:complexType name="base"><xs:sequence><xs:element name="i" type="xs:integer" maxOccurs="3"/></xs:sequence>
             <xs:attribute name="n" type="xs:integer"/>
             <xs:assert test="child-typed integer"/><xs:assert test="attr-typed n integer"/><xs:assert test="root-untyped"/></xs:complexType>
           <xs:complexType name="two"><xs:complexContent><xs:extension base="t:base"><xs:assert test="children 2"/></xs:extension></xs:complexContent></xs:complexType>
           <xs:element name="e" type="t:two"/>
           <xs:element name="w"><xs:complexType><xs:sequence><xs:element ref="t:e"/></xs:sequence></xs:complexType></xs:element>
           <xs:element name="s"><xs:complexType><xs:simpleContent><xs:extension base="xs:integer">
             <xs:assert test="value lt 10"/><xs:assert test="text 7"/></xs:extension></xs:simpleContent></xs:complexType></xs:element>"#,
    );
    assert_eq!(check(&s, r#"<e xmlns="urn:t" n="1"><i>1</i><i>2</i></e>"#), []);
    assert_eq!(check(&s, r#"<e xmlns="urn:t" n="1"><i>1</i><i>2</i><i>3</i></e>"#), [Code::CvcAssertion]);
    // The assertions of the base type are checked too.
    assert_eq!(check(&s, r#"<e xmlns="urn:t" n="x"><i>1</i><i>2</i></e>"#), [Code::CvcInvalidValue, Code::CvcAssertion]);
    // An element inside another one is checked on its own subtree.
    assert_eq!(check(&s, r#"<w xmlns="urn:t"><e n="1"><i>1</i><i>2</i></e></w>"#), []);
    assert_eq!(check(&s, r#"<s xmlns="urn:t">7</s>"#), []);
    assert_eq!(check(&s, r#"<s xmlns="urn:t">8</s>"#), [Code::CvcAssertion]);
    assert_eq!(check(&s, r#"<s xmlns="urn:t">12</s>"#), [Code::CvcAssertion, Code::CvcAssertion]);
}

#[test]
fn the_schema_rules_of_the_expressions() {
    // A static error is a mistake of the schema, where the expression is.
    let bad = schema(r#"<xs:element name="o"><xs:complexType><xs:assert test="bad"/></xs:complexType></xs:element>"#);
    assert_eq!(schema_errors(&bad), [Code::XsdXPath]);
    // Only the last alternative may have no test.
    let untested = schema(r#"<xs:element name="m"><xs:alternative type="xs:string"/><xs:alternative test="attr a = b" type="xs:int"/></xs:element>"#);
    assert_eq!(schema_errors(&untested), [Code::XsdMissingAttribute]);
    // The type of an alternative is derived from the declared type (a member of a union counts), or is xs:error.
    let underived = schema(r#"<xs:element name="m" type="xs:int"><xs:alternative test="attr a = b" type="xs:string"/></xs:element>"#);
    assert_eq!(schema_errors(&underived), [Code::XsdComponent]);
    let member = schema(
        r#"<xs:simpleType name="u"><xs:union memberTypes="xs:date xs:int"/></xs:simpleType>
           <xs:element name="m" type="t:u"><xs:alternative test="attr a = b" type="xs:date"/><xs:alternative type="xs:error"/></xs:element>"#,
    );
    assert_eq!(schema_errors(&member), []);
    // A restriction keeps the inheritability of each attribute.
    let inheritable = schema(
        r#"<xs:complexType name="b"><xs:attribute name="l" inheritable="true"/></xs:complexType>
           <xs:complexType name="r"><xs:complexContent><xs:restriction base="t:b"><xs:attribute name="l" inheritable="false"/></xs:restriction></xs:complexContent></xs:complexType>"#,
    );
    assert_ne!(schema_errors(&inheritable), []);
    // Elements of one name in a content model have equivalent type tables.
    let tables = schema(
        r#"<xs:element name="w"><xs:complexType><xs:sequence>
             <xs:element name="m"><xs:alternative test="attr a = b" type="xs:string"/></xs:element>
             <xs:element name="m"/></xs:sequence></xs:complexType></xs:element>"#,
    );
    assert_eq!(schema_errors(&tables), [Code::XsdComponent]);
    let same = schema(
        r#"<xs:element name="w"><xs:complexType><xs:sequence>
             <xs:element name="m"><xs:alternative test="attr a = b" type="xs:string"/></xs:element>
             <xs:element name="m"><xs:alternative test="attr a = b" type="xs:string"/></xs:element></xs:sequence></xs:complexType></xs:element>"#,
    );
    assert_eq!(schema_errors(&same), []);
}

#[test]
fn xpath_default_namespace_is_resolved_where_the_expression_is() {
    // `##defaultNamespace` on the schema element means the default namespace in scope at each expression, not at the schema element.
    let s = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:t" xmlns="urn:schema"
                 xpathDefaultNamespace="##defaultNamespace">
                 <xs:element name="e"><xs:complexType><xs:assert test="default urn:here" xmlns="urn:here"/></xs:complexType></xs:element>
                 <xs:element name="f"><xs:complexType><xs:assert test="default urn:schema"/></xs:complexType></xs:element>
                 <xs:element name="g"><xs:complexType><xs:assert test="default urn:t" xpathDefaultNamespace="##targetNamespace"/></xs:complexType></xs:element>
               </xs:schema>"###;
    assert_eq!(check(s, r#"<e xmlns="urn:t"/>"#), []);
    assert_eq!(check(s, r#"<f xmlns="urn:t"/>"#), []);
    assert_eq!(check(s, r#"<g xmlns="urn:t"/>"#), []);
}

/// An element that may hold elements of its own type, each with the assertion `test`.
fn nesting(test: &str) -> String {
    schema(&format!(
        r#"<xs:element name="a" type="t:A"/>
<xs:complexType name="A">
  <xs:sequence><xs:element name="a" type="t:A" minOccurs="0" maxOccurs="unbounded"/></xs:sequence>
  <xs:assert test="{test}"/>
</xs:complexType>"#
    ))
}

#[test]
fn each_document_is_one_run_of_the_expressions() {
    // The stand-in charges the run all it may take and is false once that was already done: only the second element finds the run
    // used up, and the next document starts a run of its own.
    let text = nesting("spend-run");
    for _ in 0..2 {
        assert_eq!(check(&text, r#"<a xmlns="urn:t"><a/></a>"#), [Code::CvcAssertion]);
    }
}

#[test]
fn elements_with_assertions_inside_one_another_do_not_copy_without_end() {
    // Each of the 300 nested elements would be given its own copy of the 10,000 at the bottom.
    let xml = format!(r#"<a xmlns="urn:t">{}{}{}</a>"#, "<a>".repeat(299), "<a/>".repeat(10_000), "</a>".repeat(299));
    let text = nesting("root-untyped");
    assert_eq!(check(&text, &xml), [Code::CvcNotChecked]);
    assert_eq!(check(&text, r#"<a xmlns="urn:t"><a><a/></a></a>"#), []);
}
