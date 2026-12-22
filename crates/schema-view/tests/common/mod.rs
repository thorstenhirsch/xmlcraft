//! Synthetic schemas for the tests.

#![allow(dead_code)]

use std::collections::HashMap;

use xmlcraft_schema_view::{Diagram, Node, NodeKind, SchemaSet};
use xmlcraft_xsd::{LoadRequest, Loaded, SchemaLoader, load};

/// The documents a schema of a test refers to, by their locations.
pub struct Files(pub HashMap<String, String>);

impl SchemaLoader for Files {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        let wanted = request.location.unwrap_or_default();
        self.0
            .get(wanted)
            .map(|text| Loaded { text: text.clone(), location: format!("/s/{wanted}") })
            .ok_or_else(|| format!("{wanted}: no such file"))
    }
}

pub fn set_of(text: &str) -> SchemaSet {
    set_with(text, &[])
}

pub fn set_with(text: &str, others: &[(&str, &str)]) -> SchemaSet {
    let mut files = Files(others.iter().map(|(n, t)| ((*n).to_owned(), (*t).to_owned())).collect());
    SchemaSet::new(&load(text, "/s/main.xsd", &mut files))
}

pub fn schema(body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">{body}</xs:schema>")
}

/// A purchase order with the things a diagram shows: documentation, a choice, occurrences, an extension, a group, attribute groups,
/// facets, a substitution group, a wildcard and a recursive type.
pub const PURCHASE_ORDER: &str = r###"<?xml version="1.0" encoding="UTF-8"?>
<!-- Synthetic test schema: a purchase order. Original to XmlCraft. -->
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified"
           targetNamespace="urn:example:orders" xmlns="urn:example:orders">
  <xs:annotation>
    <xs:documentation>Orders a shop sends to its warehouse.</xs:documentation>
  </xs:annotation>

  <xs:element name="order" type="OrderType">
    <xs:annotation>
      <xs:documentation>One order: who buys, where it goes and what is bought.</xs:documentation>
    </xs:annotation>
    <xs:key name="lineNumber">
      <xs:selector xpath="item"/>
      <xs:field xpath="@line"/>
    </xs:key>
  </xs:element>

  <xs:element name="comment" type="xs:string">
    <xs:annotation><xs:documentation>A free note, anywhere it is allowed.</xs:documentation></xs:annotation>
  </xs:element>
  <xs:element name="giftNote" type="xs:string" substitutionGroup="comment"/>

  <xs:complexType name="OrderType">
    <xs:sequence>
      <xs:element name="customer" type="CustomerType"/>
      <xs:group ref="Addresses"/>
      <xs:element ref="comment" minOccurs="0" maxOccurs="3"/>
      <xs:element name="item" type="ItemType" maxOccurs="unbounded"/>
      <xs:choice minOccurs="0">
        <xs:element name="creditCard" type="CardType"/>
        <xs:element name="invoice" type="xs:string"/>
        <xs:sequence>
          <xs:element name="voucher" type="VoucherCode"/>
          <xs:element name="pin" type="xs:positiveInteger" minOccurs="0"/>
        </xs:sequence>
      </xs:choice>
      <xs:any namespace="##other" processContents="lax" minOccurs="0" maxOccurs="unbounded"/>
    </xs:sequence>
    <xs:attributeGroup ref="Tracking"/>
    <xs:attribute name="currency" type="Currency" default="EUR"/>
  </xs:complexType>

  <xs:group name="Addresses">
    <xs:sequence>
      <xs:element name="shipTo" type="AddressType"/>
      <xs:element name="billTo" type="AddressType" minOccurs="0"/>
    </xs:sequence>
  </xs:group>

  <xs:attributeGroup name="Tracking">
    <xs:attribute name="id" type="xs:ID" use="required">
      <xs:annotation><xs:documentation>The number of the order.</xs:documentation></xs:annotation>
    </xs:attribute>
    <xs:attribute name="placed" type="xs:dateTime"/>
  </xs:attributeGroup>

  <xs:complexType name="PartyType">
    <xs:sequence>
      <xs:element name="name" type="Name"/>
      <xs:element name="email" type="Email" minOccurs="0" maxOccurs="3"/>
    </xs:sequence>
    <xs:attribute name="vatId" type="xs:token"/>
  </xs:complexType>

  <xs:complexType name="CustomerType">
    <xs:annotation><xs:documentation>A party with a customer number.</xs:documentation></xs:annotation>
    <xs:complexContent>
      <xs:extension base="PartyType">
        <xs:sequence>
          <xs:element name="number" type="xs:positiveInteger"/>
          <xs:element name="referredBy" type="CustomerType" minOccurs="0"/>
        </xs:sequence>
      </xs:extension>
    </xs:complexContent>
  </xs:complexType>

  <xs:complexType name="AddressType">
    <xs:sequence>
      <xs:element name="street" type="Name" maxOccurs="2"/>
      <xs:element name="city" type="Name"/>
      <xs:element name="postcode" type="xs:token"/>
      <xs:element name="country" type="CountryCode"/>
    </xs:sequence>
  </xs:complexType>

  <xs:complexType name="ItemType">
    <xs:annotation><xs:documentation>One article of the order. A bundle holds other items.</xs:documentation></xs:annotation>
    <xs:sequence>
      <xs:element name="product" type="Name"/>
      <xs:element name="quantity" type="Quantity"/>
      <xs:element name="price" type="PriceType"/>
      <xs:element name="bundle" minOccurs="0">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="item" type="ItemType" minOccurs="2" maxOccurs="unbounded"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:sequence>
    <xs:attribute name="line" type="xs:positiveInteger" use="required"/>
  </xs:complexType>

  <xs:complexType name="PriceType">
    <xs:simpleContent>
      <xs:extension base="Amount">
        <xs:attribute name="taxRate" type="TaxRate" default="0.19"/>
      </xs:extension>
    </xs:simpleContent>
  </xs:complexType>

  <xs:complexType name="CardType">
    <xs:all>
      <xs:element name="holder" type="Name"/>
      <xs:element name="number" type="CardNumber"/>
      <xs:element name="expires" type="xs:gYearMonth"/>
    </xs:all>
  </xs:complexType>

  <xs:simpleType name="Name">
    <xs:restriction base="xs:string"><xs:minLength value="1"/><xs:maxLength value="80"/></xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="Email">
    <xs:restriction base="Name"><xs:pattern value="[^@]+@[^@]+"/></xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="Currency">
    <xs:restriction base="xs:string">
      <xs:enumeration value="EUR"/><xs:enumeration value="USD"/><xs:enumeration value="GBP"/>
      <xs:enumeration value="CHF"/><xs:enumeration value="SEK"/>
    </xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="CountryCode">
    <xs:restriction base="xs:string"><xs:pattern value="[A-Z]{2}"/></xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="Quantity">
    <xs:restriction base="xs:positiveInteger"><xs:maxInclusive value="999"/></xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="Amount">
    <xs:restriction base="xs:decimal"><xs:minInclusive value="0"/><xs:fractionDigits value="2"/></xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="TaxRate">
    <xs:restriction base="xs:decimal"><xs:minInclusive value="0"/><xs:maxExclusive value="1"/></xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="CardNumber">
    <xs:restriction base="xs:string"><xs:pattern value="\d{16}"/></xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="VoucherCode">
    <xs:union memberTypes="xs:positiveInteger CountryCode"/>
  </xs:simpleType>
</xs:schema>
"###;

/// The diagram as indented text, one node to a line: what it is, its title, type, occurrence, note and state.
pub fn outline(diagram: &Diagram) -> String {
    let mut out = String::new();
    let mut stack: Vec<(usize, usize)> = diagram.roots.iter().rev().map(|&r| (r, 0)).collect();
    while let Some((index, depth)) = stack.pop() {
        let node = &diagram.nodes[index];
        out.push_str(&"  ".repeat(depth));
        out.push_str(&line(node));
        out.push('\n');
        stack.extend(node.children.iter().rev().map(|&c| (c, depth + 1)));
    }
    out
}

fn line(node: &Node) -> String {
    let mut out = node.title();
    if node.kind == NodeKind::Group {
        out = format!("group {out}");
    }
    if let Some(t) = node.subtitle().filter(|_| matches!(node.kind, NodeKind::Element | NodeKind::Attribute | NodeKind::Any)) {
        out.push_str(&format!(" : {t}"));
    }
    if let Some(o) = node.occurrence() {
        out.push_str(&format!(" [{o}]"));
    }
    if node.flags.recursive {
        out.push_str(" (recursive)");
    }
    if node.flags.missing {
        out.push_str(" (missing)");
    }
    if node.expansion == xmlcraft_schema_view::Expansion::Closed {
        out.push_str(" +");
    }
    out
}
