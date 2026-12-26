//! Diagnostics: what is wrong with a document, and where.
//!
//! Every problem has a [`Code`]. The code fixes the stable key (for translation and for scripts), the severity and an English message
//! template; the arguments fill the template's `{0}`, `{1}`. The span is a byte range of the document.

use std::ops::Range;

/// How serious a problem is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

macro_rules! codes {
    ($($variant:ident => ($key:literal, $severity:ident, $message:literal)),* $(,)?) => {
        /// What kind of problem a diagnostic reports.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Code {
            $(#[doc = $message] $variant),*
        }

        impl Code {
            /// Every code.
            pub const ALL: &'static [Code] = &[$(Code::$variant),*];

            /// A stable identifier such as `xml.mismatched-end-tag`.
            pub fn key(self) -> &'static str {
                match self { $(Code::$variant => $key),* }
            }

            /// Whether the problem is the breaking of a validity constraint (the key starts with `vc.`, or `cvc.` for a schema): the
            /// document is well-formed, but it does not meet its DTD or schema.
            pub fn is_validity(self) -> bool {
                self.key().starts_with("vc.") || self.key().starts_with("cvc.")
            }

            pub fn severity(self) -> Severity {
                match self { $(Code::$variant => Severity::$severity),* }
            }

            /// The English message, with `{0}`, `{1}` for the arguments.
            pub fn template(self) -> &'static str {
                match self { $(Code::$variant => $message),* }
            }
        }
    };
}

codes! {
    // Well-formedness: elements and tags
    MismatchedEndTag => ("xml.mismatched-end-tag", Error, "The end tag </{1}> does not match the start tag <{0}>."),
    UnmatchedEndTag => ("xml.unmatched-end-tag", Error, "There is no open element to close with </{0}>."),
    UnclosedElement => ("xml.unclosed-element", Error, "The element <{0}> is not closed."),
    UnterminatedTag => ("xml.unterminated-tag", Error, "The tag is not closed: expected '>'."),
    UnterminatedEndTag => ("xml.unterminated-end-tag", Error, "The end tag is not closed: expected '>'."),
    MissingEndTagName => ("xml.missing-end-tag-name", Error, "The end tag has no name."),
    InvalidName => ("xml.invalid-name", Error, "'{0}' is not a valid name."),
    // Well-formedness: attributes
    UnterminatedAttrValue => ("xml.unterminated-attribute-value", Error, "The attribute value is not closed: expected {0}."),
    AttrWithoutValue => ("xml.attribute-without-value", Error, "The attribute '{0}' has no value: expected =\"...\"."),
    MissingAttrValue => ("xml.missing-attribute-value", Error, "The attribute '{0}' has no value after '='."),
    UnquotedAttrValue => ("xml.unquoted-attribute-value", Error, "The attribute value must be in quotes."),
    MissingAttrName => ("xml.missing-attribute-name", Error, "A value needs an attribute name before it."),
    DuplicateAttribute => ("xml.duplicate-attribute", Error, "The attribute '{0}' is given more than once."),
    // Well-formedness: character data
    BareAmpersand => ("xml.bare-ampersand", Error, "'&' must start a reference; write '&amp;' for a literal ampersand."),
    BareLessThan => ("xml.bare-less-than", Error, "'<' must start a tag; write '&lt;' for a literal less-than sign."),
    CdataEndInContent => ("xml.cdata-end-in-content", Error, "']]>' is not allowed in text; write ']]&gt;'."),
    UnexpectedCharacter => ("xml.unexpected-character", Error, "Unexpected '{0}'."),
    InvalidChar => ("xml.invalid-character", Error, "The character U+{0} is not allowed in XML."),
    InvalidCharRef => ("xml.invalid-character-reference", Error, "The character reference '{0}' is not a character XML allows."),
    UndeclaredEntity => ("xml.undeclared-entity", Error, "The entity '{0}' is not declared."),
    EntityUnparsed => ("xml.unparsed-entity-reference", Error, "The entity '{0}' is unparsed (it has a notation), so it cannot be referenced in text."),
    EntityExternalInAttribute => ("xml.external-entity-in-attribute", Error, "The external entity '{0}' cannot be referenced in an attribute value."),
    EntityLtInAttribute => ("xml.less-than-in-attribute-entity", Error, "The replacement text of the entity '{0}' contains '<', which an attribute value cannot."),
    EntityNotWellFormed => ("xml.entity-not-well-formed", Error, "The replacement text of the entity '{0}' is not well-formed: {1}"),
    EntityExternalStandalone => ("xml.entity-declared-externally", Error, "The entity '{0}' is declared outside the document, but the document is standalone."),
    // Well-formedness: constructs
    UnterminatedComment => ("xml.unterminated-comment", Error, "The comment is not closed: expected '-->'."),
    DoubleHyphenInComment => ("xml.double-hyphen-in-comment", Error, "'--' is not allowed inside a comment."),
    UnterminatedCdata => ("xml.unterminated-cdata", Error, "The CDATA section is not closed: expected ']]>'."),
    UnterminatedPi => ("xml.unterminated-pi", Error, "The processing instruction is not closed: expected '?>'."),
    MissingPiTarget => ("xml.missing-pi-target", Error, "The processing instruction has no target name."),
    ReservedPiTarget => ("xml.reserved-pi-target", Error, "The processing instruction target '{0}' is reserved."),
    UnterminatedLiteral => ("xml.unterminated-literal", Error, "The quoted string is not closed: expected {0}."),
    MissingSpace => ("xml.missing-space", Error, "Whitespace is needed before '{0}'."),
    BadPubidLiteral => ("xml.bad-public-identifier", Error, "The character '{0}' is not allowed in a public identifier."),
    UnknownDeclaration => ("xml.unknown-declaration", Error, "'{0}' is not a markup declaration."),
    BadEntityValue => ("xml.bad-entity-value", Error, "In an entity value, '{0}' must start a reference."),
    PeInDeclaration => ("xml.parameter-entity-in-declaration", Error, "A parameter-entity reference cannot be used inside a declaration of the internal subset."),
    UnterminatedDecl => ("xml.unterminated-declaration", Error, "The declaration is not closed: expected '>'."),
    // Well-formedness: document structure
    ContentOutsideRoot => ("xml.content-outside-root", Error, "Text is not allowed outside the root element."),
    MultipleRoots => ("xml.multiple-roots", Error, "A document can have only one root element."),
    NoRootElement => ("xml.no-root-element", Error, "The document has no root element."),
    MisplacedXmlDecl => ("xml.misplaced-xml-declaration", Error, "The XML declaration must be at the very start of the document."),
    UnterminatedXmlDecl => ("xml.unterminated-xml-declaration", Error, "The XML declaration is not closed: expected '?>'."),
    MissingVersion => ("xml.missing-version", Error, "The XML declaration needs a version."),
    BadVersion => ("xml.bad-version", Error, "'{0}' is not a valid XML version; expected 1.0."),
    UnsupportedVersion => ("xml.unsupported-version", Warning, "The document is checked as XML 1.0; version '{0}' is not fully supported."),
    BadEncodingName => ("xml.bad-encoding-name", Error, "'{0}' is not a valid encoding name."),
    BadStandalone => ("xml.bad-standalone", Error, "The value of standalone must be \"yes\" or \"no\", not '{0}'."),
    PseudoAttrOrder => ("xml.declaration-attribute-order", Error, "In the XML declaration, '{0}' must come before '{1}'."),
    UnknownPseudoAttr => ("xml.unknown-declaration-attribute", Error, "'{0}' is not allowed in the XML declaration."),
    DuplicatePseudoAttr => ("xml.duplicate-declaration-attribute", Error, "'{0}' is given more than once in the XML declaration."),
    MisplacedDoctype => ("xml.misplaced-doctype", Error, "The DOCTYPE must come before the root element."),
    MultipleDoctype => ("xml.multiple-doctype", Error, "A document can have only one DOCTYPE."),
    MissingDoctypeName => ("xml.missing-doctype-name", Error, "The DOCTYPE needs the name of the root element."),
    BadDoctype => ("xml.bad-doctype", Error, "The DOCTYPE is malformed: {0}."),
    UnterminatedDoctype => ("xml.unterminated-doctype", Error, "The DOCTYPE is not closed: expected '>'."),
    // The DTD: declarations, entities and conditional sections (read by `xmlcraft-dtd`)
    DtdBadContentModel => ("dtd.bad-content-model", Error, "The content model is malformed: {0}."),
    DtdBadAttlist => ("dtd.bad-attribute-declaration", Error, "The attribute-list declaration is malformed: {0}."),
    DtdBadEntityDecl => ("dtd.bad-entity-declaration", Error, "The entity declaration is malformed: {0}."),
    DtdBadNotation => ("dtd.bad-notation-declaration", Error, "The notation declaration is malformed: {0}."),
    DtdBadConditional => ("dtd.bad-conditional-section", Error, "The conditional section is malformed: {0}."),
    DtdConditionalInInternal => ("dtd.conditional-in-internal-subset", Error, "A conditional section is only allowed in the external subset."),
    DtdUndeclaredPe => ("dtd.undeclared-parameter-entity", Error, "The parameter entity '%{0};' is not declared."),
    DtdUndeclaredPeUnread => ("dtd.undeclared-parameter-entity-unread", Warning, "The parameter entity '%{0};' is not declared (it may be declared in a part of the DTD that was not read)."),
    DtdBadPeReference => ("dtd.bad-parameter-entity-reference", Error, "The parameter-entity reference is malformed: {0}."),
    DtdPeBetweenDeclarations => ("dtd.parameter-entity-between-declarations", Error, "A parameter entity used between declarations must hold whole declarations, but one begins in it and ends outside it."),
    DtdRecursiveEntity => ("dtd.recursive-entity", Error, "The entity '{0}' contains a reference to itself."),
    DtdBadTextDecl => ("dtd.bad-text-declaration", Error, "The text declaration is malformed: {0}."),
    DtdExternalNotRead => ("dtd.external-not-read", Warning, "The external {0} was not read: {1}."),
    DtdLimit => ("dtd.limit", Error, "The DTD is too large or nested too deeply: {0}."),
    // The declarations of a DTD: validity constraints (XML 1.0 §3.2 to §4.7) and the non-normative determinism rule (appendix E)
    VcDuplicateElement => ("vc.duplicate-element-declaration", Error, "The element '{0}' is declared more than once."),
    VcDuplicateMixedName => ("vc.duplicate-mixed-content-name", Error, "The name '{0}' appears more than once in the mixed content model."),
    DtdNonDeterministic => ("dtd.non-deterministic-content-model", Warning, "The content model of '{0}' is not deterministic: an element '{1}' can be matched in more than one way."),
    VcOneIdPerElement => ("vc.one-id-attribute-per-element", Error, "The element '{0}' has more than one attribute of type ID."),
    VcIdAttributeDefault => ("vc.id-attribute-default", Error, "The ID attribute '{1}' of '{0}' must be #IMPLIED or #REQUIRED."),
    VcOneNotationPerElement => ("vc.one-notation-attribute-per-element", Error, "The element '{0}' has more than one attribute of type NOTATION."),
    VcNotationOnEmpty => ("vc.notation-attribute-on-empty-element", Error, "The NOTATION attribute '{1}' is declared for the EMPTY element '{0}'."),
    VcDuplicateToken => ("vc.duplicate-enumeration-token", Error, "'{1}' is listed more than once in the type of the attribute '{0}'."),
    VcNotationNotDeclared => ("vc.notation-not-declared", Error, "The notation '{0}' is not declared."),
    VcAttributeDefault => ("vc.attribute-default-value", Error, "The default value of the attribute '{0}' is not valid for its type: {1}."),
    VcPeNesting => ("vc.proper-parameter-entity-nesting", Error, "The replacement text of a parameter entity is not properly nested with {0}."),
    VcDuplicateNotation => ("vc.duplicate-notation-declaration", Error, "The notation '{0}' is declared more than once."),
    // A document against its DTD: validity constraints (XML 1.0 §2.8 to §4.1)
    VcNoDtd => ("vc.no-dtd", Error, "The document has no DOCTYPE, so there is nothing to validate it against."),
    VcEntityNotDeclared => ("vc.entity-declared", Error, "The entity '{0}' is not declared."),
    VcRootElement => ("vc.root-element-type", Error, "The root element is '{0}', but the DOCTYPE names '{1}'."),
    VcElementNotDeclared => ("vc.element-not-declared", Error, "The element '{0}' is not declared."),
    VcEmptyHasContent => ("vc.empty-element-has-content", Error, "The element '{0}' is declared EMPTY, but it has content."),
    VcChildNotAllowed => ("vc.child-not-allowed", Error, "The element '{0}' is not allowed here: {1}."),
    VcContentIncomplete => ("vc.content-incomplete", Error, "The element '{0}' is not complete: {1}."),
    VcTextNotAllowed => ("vc.text-not-allowed", Error, "The element '{0}' has element content, so it cannot have text."),
    VcAttributeNotDeclared => ("vc.attribute-not-declared", Error, "The attribute '{1}' is not declared for the element '{0}'."),
    VcRequiredAttribute => ("vc.required-attribute-missing", Error, "The element '{0}' needs the attribute '{1}'."),
    VcFixedAttribute => ("vc.fixed-attribute-value", Error, "The attribute '{0}' must have the value '{1}'."),
    VcAttributeValue => ("vc.attribute-value", Error, "The value of the attribute '{0}' is not valid: {1}."),
    VcDuplicateId => ("vc.duplicate-id", Error, "The ID '{0}' is used more than once."),
    VcIdrefNotFound => ("vc.idref-has-no-id", Error, "No element has the ID '{0}'."),
    VcEntityAttribute => ("vc.entity-attribute-not-unparsed", Error, "'{0}' is not the name of an unparsed entity."),
    VcStandalone => ("vc.standalone-document", Error, "The document is standalone, but {0}."),
    CvcNotDeclared => ("cvc.element-not-declared", Error, "No declaration was found for the element '{0}'."),
    CvcWildcardNotDeclared => ("cvc.wildcard-element-not-declared", Error, "No declaration was found for the element '{0}', which a wildcard of its parent lets in but asks to be validated."),
    CvcAbstractElement => ("cvc.abstract-element", Error, "The element '{0}' is abstract, so it cannot appear in a document."),
    CvcAbstractType => ("cvc.abstract-type", Error, "The type '{1}' of the element '{0}' is abstract; the element needs an xsi:type that names a type derived from it."),
    CvcXsiType => ("cvc.xsi-type", Error, "The xsi:type of the element '{0}' cannot be used: {1}."),
    CvcNotNillable => ("cvc.not-nillable", Error, "The element '{0}' is not nillable, so it cannot have xsi:nil=\"true\"."),
    CvcNilContent => ("cvc.nilled-element-has-content", Error, "The element '{0}' has xsi:nil=\"true\", so it must have no content: {1}."),
    CvcNilFixed => ("cvc.nilled-element-is-fixed", Error, "The element '{0}' has xsi:nil=\"true\", but its declaration fixes the value '{1}'."),
    CvcBadNil => ("cvc.bad-xsi-nil", Error, "The value of xsi:nil on '{0}' is not valid: {1}."),
    CvcChildNotAllowed => ("cvc.child-not-allowed", Error, "The element '{0}' is not allowed here: {1}."),
    CvcContentIncomplete => ("cvc.content-incomplete", Error, "The element '{0}' is not complete: {1}."),
    CvcTextNotAllowed => ("cvc.text-not-allowed", Error, "The element '{0}' cannot contain text: {1}."),
    CvcInvalidValue => ("cvc.invalid-value", Error, "The value of {0} is not valid: {1}."),
    CvcFixedValue => ("cvc.fixed-value", Error, "The value of {0} must be '{1}'."),
    CvcAttributeNotAllowed => ("cvc.attribute-not-allowed", Error, "The attribute '{1}' is not allowed on the element '{0}'."),
    CvcAttributeNotDeclared => ("cvc.attribute-not-declared", Error, "No declaration was found for the attribute '{1}' of the element '{0}', which a wildcard lets in but asks to be validated."),
    CvcAttributeRequired => ("cvc.attribute-required", Error, "The element '{0}' needs the attribute '{1}'."),
    CvcDuplicateId => ("cvc.duplicate-id", Error, "The ID '{0}' is used more than once."),
    CvcIdrefNotFound => ("cvc.idref-has-no-id", Error, "No element has the ID '{0}'."),
    CvcKeyDuplicate => ("cvc.duplicate-key-value", Error, "The value ({1}) is not unique for the constraint '{0}'."),
    CvcKeyMissing => ("cvc.key-field-missing", Error, "The key '{0}' needs {1}."),
    CvcFieldMultiple => ("cvc.field-selects-many", Error, "A field of the constraint '{0}' selects {1}."),
    CvcFieldNotSimple => ("cvc.field-not-simple", Error, "A field of the constraint '{0}' selects the element '{1}', which does not have a simple type."),
    CvcKeyrefNoKey => ("cvc.keyref-has-no-key", Error, "The value ({1}) of the keyref '{0}' matches no key."),
    CvcLimit => ("cvc.limit", Error, "The document is too deep to be validated against the schema: {0}."),
    CvcUnsupported11 => ("cvc.unsupported-1-1", Error, "The document is not fully checked, so it is not reported valid: its schema uses {0} (XML Schema 1.1), which is not supported yet."),
    CvcAssertion => ("cvc.assertion", Error, "The element '{0}' does not satisfy the assertion '{1}'."),
    CvcNotChecked => ("cvc.not-checked", Error, "{0} is not checked, so the document is not reported valid: {1}."),
    CvcErrorType => ("cvc.type-alternative-error", Error, "The element '{0}' is not valid: the type alternative its attributes select is xs:error."),
    // Namespaces
    InvalidQName => ("ns.invalid-qname", Error, "'{0}' is not a valid qualified name."),
    UnboundPrefix => ("ns.unbound-prefix", Error, "The namespace prefix '{0}' is not declared."),
    EmptyNamespaceName => ("ns.empty-namespace-name", Error, "The prefix '{0}' cannot be bound to an empty namespace name."),
    ColonInName => ("ns.colon-in-name", Error, "The name '{0}' cannot contain a colon in a namespace-aware document."),
    ReservedPrefix => ("ns.reserved-prefix", Error, "The prefix '{0}' is reserved and cannot be declared this way."),
    ReservedNamespace => ("ns.reserved-namespace", Error, "The namespace name '{0}' cannot be bound to the prefix '{1}'."),
    DuplicateExpandedAttribute => ("ns.duplicate-expanded-attribute", Error, "The attributes '{0}' and '{1}' have the same expanded name."),
    // XML Schema: schema documents (read by `xmlcraft-xsd`)
    XsdNotASchema => ("xsd.not-a-schema", Error, "The root element is '{0}', not 'schema' in the namespace http://www.w3.org/2001/XMLSchema."),
    XsdUnexpectedElement => ("xsd.unexpected-element", Error, "The element '{0}' is not allowed in '{1}' here."),
    XsdUnexpectedText => ("xsd.unexpected-text", Error, "'{0}' cannot contain text."),
    XsdUnknownAttribute => ("xsd.unknown-attribute", Error, "The attribute '{0}' is not allowed on '{1}'."),
    XsdMissingAttribute => ("xsd.missing-attribute", Error, "'{0}' needs the attribute '{1}'."),
    XsdBadValue => ("xsd.bad-attribute-value", Error, "The value of '{0}' is not valid: {1}."),
    XsdConflict => ("xsd.conflicting-attributes", Error, "'{0}' cannot be given with {1}."),
    XsdDuplicateChild => ("xsd.duplicate-child", Error, "'{0}' may have only one '{1}'."),
    XsdMissingContent => ("xsd.missing-content", Error, "'{0}' needs {1}."),
    XsdDuplicateId => ("xsd.duplicate-id", Error, "The id '{0}' is used more than once in the schema document."),
    XsdOccurs => ("xsd.min-occurs-over-max-occurs", Error, "minOccurs {0} is greater than maxOccurs {1}."),
    XsdLimit => ("xsd.limit", Error, "The schema document is too large or nested too deeply: {0}."),
    XsdLimitReached => ("xsd.limit-reached", Warning, "The content of '{0}' is checked only in part: {1}."),
    XsdLoadFailed => ("xsd.document-not-loaded", Error, "The schema document '{0}' could not be loaded: {1}."),
    XsdSchemaUnavailable => ("xsd.schema-unavailable", Error, "The document cannot be checked against a schema: {0}."),
    XsdImportNotLoaded => ("xsd.import-not-loaded", Warning, "The schema document for the import '{0}' could not be loaded: {1}."),
    XsdNotASchemaDocument => ("xsd.not-a-schema-document", Error, "'{0}' is not a schema document."),
    XsdIncludeNamespace => ("xsd.include-namespace", Error, "The included document '{0}' has the target namespace '{1}', not that of the including schema."),
    XsdImportSameNamespace => ("xsd.import-own-namespace", Error, "A schema cannot import its own target namespace '{0}'."),
    XsdImportNeedsNamespace => ("xsd.import-without-namespace", Error, "A schema with no target namespace must say which namespace it imports."),
    XsdImportNamespace => ("xsd.import-namespace-mismatch", Error, "The document '{0}' was imported for the namespace '{1}', but is in another."),
    XsdUnresolved => ("xsd.unresolved-reference", Error, "The {0} '{1}' is not defined."),
    XsdNotImported => ("xsd.namespace-not-imported", Error, "The {0} '{1}' is in a namespace this schema document does not import."),
    XsdDuplicateComponent => ("xsd.duplicate-definition", Error, "The {0} '{1}' is defined more than once."),
    XsdCircular => ("xsd.circular-definition", Error, "The definition of '{0}' refers back to itself: {1}."),
    XsdWrongKind => ("xsd.wrong-kind-of-type", Error, "'{0}' is {1}."),
    XsdFacetProblem => ("xsd.facet", Error, "In the type '{0}': {1}."),
    XsdDerivationNotAllowed => ("xsd.derivation-not-allowed", Error, "The type '{0}' cannot be derived this way: {1}."),
    XsdAmbiguous => ("xsd.unique-particle-attribution", Error, "The content model of '{0}' is ambiguous: {1}."),
    XsdComponent => ("xsd.component", Error, "{0}: {1}."),
    XsdValueConstraint => ("xsd.value-constraint", Error, "The default or fixed value of '{0}' is not allowed: {1}."),
    XsdRedefine => ("xsd.redefine", Error, "The redefinition of '{0}' is not valid: {1}."),
    XsdRestriction => ("xsd.invalid-restriction", Error, "The type '{0}' is not a valid restriction of its base: {1}."),
    XsdUnsupported => ("xsd.unsupported", Warning, "{0} is not supported yet: {1}."),
    XsdUnsupported11 => ("xsd.unsupported-1-1", Warning, "{0} is XML Schema 1.1 and not supported yet: {1}."),
    XsdXPath => ("xsd.xpath", Error, "The XPath expression '{0}' is not valid: {1}."),
    XsdTooDeep => ("xsd.too-deep", Error, "The definition of '{0}' is nested too deeply."),
    XsdTooManyDocuments => ("xsd.too-many-documents", Error, "The schema is made of too many documents: {0}."),
    // JSON, JSONC, JSON5 and JSON Lines (read by `xmlcraft-json-syntax`)
    JsonUnexpectedToken => ("json.unexpected-token", Error, "Unexpected {0}."),
    JsonExpectedValue => ("json.expected-value", Error, "A value is expected here."),
    JsonExpectedColon => ("json.expected-colon", Error, "A ':' is expected after the name."),
    JsonExpectedComma => ("json.expected-comma", Error, "A ',' is expected between the items."),
    JsonExpectedKey => ("json.expected-key", Error, "A name in quotes is expected here."),
    JsonUnclosedObject => ("json.unclosed-object", Error, "The object is not closed: expected '}'."),
    JsonUnclosedArray => ("json.unclosed-array", Error, "The array is not closed: expected ']'."),
    JsonUnterminatedString => ("json.unterminated-string", Error, "The string is not closed: expected {0}."),
    JsonInvalidEscape => ("json.invalid-escape", Error, "'{0}' is not a valid escape in a string."),
    JsonControlCharacter => ("json.control-character", Error, "A control character in a string must be written as an escape."),
    JsonInvalidNumber => ("json.invalid-number", Error, "'{0}' is not a valid number."),
    JsonTrailingComma => ("json.trailing-comma", Error, "A ',' before the closing bracket is not allowed here."),
    JsonCommentNotAllowed => ("json.comment-not-allowed", Error, "Comments are not allowed in JSON; use JSON with comments (JSONC) or JSON5 for a document that has them."),
    JsonSingleQuotes => ("json.single-quotes", Error, "Strings are written in double quotes in JSON."),
    JsonUnquotedKey => ("json.unquoted-key", Error, "The name must be in double quotes in JSON."),
    JsonDuplicateKey => ("json.duplicate-key", Warning, "The name '{0}' is used more than once in the object."),
    JsonTrailingContent => ("json.trailing-content", Error, "Only one value is allowed in a JSON document."),
    JsonEmpty => ("json.empty-document", Error, "The document has no value."),
    JsonUnterminatedComment => ("json.unterminated-comment", Error, "The comment is not closed: expected '*/'."),
    JsonTooDeep => ("json.too-deep", Error, "Values nested deeper than {0} levels are not read."),
    // YAML (read by `xmlcraft-yaml-syntax`)
    YamlSyntax => ("yaml.syntax-error", Error, "{0}"),
    YamlAliasTooLarge => ("yaml.alias-too-large", Error, "The aliases expand to more than {0} values; the rest is not expanded."),
    YamlDuplicateKey => ("yaml.duplicate-key", Warning, "The key '{0}' is used more than once in the mapping."),
    YamlTooDeep => ("yaml.too-deep", Error, "Values nested deeper than {0} levels are not read."),
    YamlBadMerge => ("yaml.bad-merge", Warning, "The value of '<<' must be a mapping or a list of mappings."),
    // JSON Schema (checked by `xmlcraft-json`, for JSON and YAML documents)
    // HTML5 (read by `xmlcraft-html`)
    HtmlUnclosedElement => ("html.unclosed-element", Warning, "The element '{0}' is not closed."),
    HtmlUnclosedBefore => ("html.unclosed-before-end-tag", Warning, "The element '{0}' is not closed: the end tag of '{1}' comes first."),
    HtmlStrayEndTag => ("html.stray-end-tag", Warning, "The end tag '{0}' has no start tag to end."),
    HtmlVoidEndTag => ("html.void-end-tag", Warning, "'{0}' is a void element: it has no content and no end tag."),
    HtmlSelfClosing => ("html.self-closing-ignored", Warning, "The '/' at the end of the start tag of '{0}' does nothing in HTML: the element stays open."),
    HtmlUnknownElement => ("html.unknown-element", Warning, "'{0}' is not an HTML element (the name of a custom element has a hyphen)."),
    HtmlObsoleteElement => ("html.obsolete-element", Warning, "'{0}' is obsolete in HTML5."),
    HtmlDuplicateId => ("html.duplicate-id", Warning, "The id '{0}' is used more than once."),
    HtmlDuplicateAttribute => ("html.duplicate-attribute", Error, "The attribute '{0}' is given more than once: only the first counts."),
    HtmlUnfinishedTag => ("html.unfinished-tag", Error, "The tag is not finished: expected '>'."),
    HtmlUnterminatedComment => ("html.unterminated-comment", Error, "The comment is not closed: expected '-->'."),
    HtmlMissingDoctype => ("html.missing-doctype", Warning, "The document has no <!DOCTYPE html>: browsers show it in quirks mode."),
    HtmlMissingAlt => ("html.missing-alt", Warning, "The image has no alt attribute: people who cannot see it get nothing."),
    HtmlTooDeep => ("html.too-deep", Error, "Elements nested deeper than {0} levels are not read."),
    JsonSchemaViolation => ("json-schema.violation", Error, "{0}"),
    JsonSchemaUnavailable => ("json-schema.unavailable", Warning, "The document cannot be checked against its schema '{0}': {1}."),
    JsonSchemaFormat => ("json-schema.format", Warning, "{0}"),
    JsonSchemaRefUnavailable => ("json-schema.reference-unavailable", Warning, "The schema document '{0}' that the schema refers to could not be read: {1}."),
    JsonSchemaInvalid => ("json-schema.invalid-schema", Error, "{0}"),
    // Schematron rules (named by an `xml-model` processing instruction)
    // XBRL instances (the checks of the specification that need no taxonomy)
    XbrlError => ("xbrl.error", Error, "{0}"),
    XbrlWarning => ("xbrl.warning", Warning, "{0}"),
    SchematronError => ("schematron.error", Error, "{0}"),
    SchematronWarning => ("schematron.warning", Warning, "{0}"),
    SchematronInfo => ("schematron.info", Info, "{0}"),
    SchematronUnavailable => ("schematron.unavailable", Warning, "The Schematron rules '{0}' cannot be used: {1}."),
    SchematronProblem => ("schematron.problem", Warning, "A Schematron check could not be run: {0}"),
    // RELAX NG (`xmlcraft-relaxng`): a document that does not match its schema, a schema that is not correct, and a schema that
    // cannot be used (the name it is given by, and why).
    RelaxNgValidity => ("cvc.relaxng", Error, "{0}"),
    RelaxNgSchema => ("relaxng.schema", Error, "{0}"),
    RelaxNgUnavailable => ("relaxng.unavailable", Error, "The RELAX NG schema '{0}' cannot be used: {1}."),
    // The rules of an electronic invoice (EN 16931 and its CIUS, run by F8 on an invoice): the rule, what it says (and, not in the
    // message, the rule set)
    EinvoiceRuleFatal => ("einvoice.rule.fatal", Error, "{0}: {1}"),
    EinvoiceRuleWarning => ("einvoice.rule.warning", Warning, "{0}: {1}"),
    EinvoiceRuleInfo => ("einvoice.rule.information", Info, "{0}: {1}"),
    // BSON (shown as Extended JSON; `xmlcraft-bson`)
    BsonInvalid => ("bson.invalid-value", Error, "{0}"),
    // XQuery
    XQueryStatic => ("xquery.static-error", Error, "{0}: {1}"),
    // Limits
    NestingTooDeep => ("limit.nesting-too-deep", Warning, "Elements nested deeper than {0} levels are not shown as a tree."),
    TooManyDiagnostics => ("limit.too-many-diagnostics", Info, "Further problems are not shown."),
    TooLarge => ("limit.too-large", Error, "The document is too large to analyse."),
}

/// One problem found in a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: Code,
    /// Where it is, as a byte range of the document (empty for a problem at a point).
    pub span: Range<usize>,
    /// Fills the placeholders of the message template.
    pub args: Vec<String>,
    /// The entity whose text the problem is in, when it is not in the document's own text (the span is then the reference to it).
    pub within: Option<String>,
}

impl Diagnostic {
    pub fn new(code: Code, span: Range<usize>, args: Vec<String>) -> Self {
        Self { code, span, args, within: None }
    }

    pub fn severity(&self) -> Severity {
        self.code.severity()
    }

    /// The English message: the code's template with each `{N}` replaced by argument `N`. It is filled in one pass, so an argument that
    /// looks like a placeholder stays as it is, and a placeholder without an argument stays visible.
    pub fn message(&self) -> String {
        let mut out = String::new();
        let mut rest = self.code.template();
        while let Some(open) = rest.find('{') {
            let (head, tail) = rest.split_at(open);
            out.push_str(head);
            let filled = tail
                .strip_prefix('{')
                .and_then(|t| t.split_once('}'))
                .and_then(|(index, after)| Some((self.args.get(index.parse::<usize>().ok()?)?, after)));
            match filled {
                Some((arg, after)) => {
                    out.push_str(arg);
                    rest = after;
                }
                None => {
                    out.push('{');
                    rest = tail.strip_prefix('{').unwrap_or_default();
                }
            }
        }
        out.push_str(rest);
        match &self.within {
            Some(entity) => format!("{} (in the entity '{entity}').", out.strip_suffix('.').unwrap_or(&out)),
            None => out,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_templates_use_at_most_two_arguments_without_gaps() {
        let mut seen = std::collections::HashSet::new();
        for code in Code::ALL {
            assert!(seen.insert(code.key()), "duplicate key {}", code.key());
            assert!(code.key().contains('.') && code.key().is_ascii());
            let template = code.template();
            assert!(!template.contains("{2}"), "{} uses an argument no code supplies", code.key());
            // The arguments used start at `{0}` and have no gaps.
            let used: Vec<usize> = template.match_indices('{').filter_map(|(i, _)| template.get(i + 1..)?.split_once('}')?.0.parse().ok()).collect();
            let count = used.iter().max().map_or(0, |max| max + 1);
            assert!((0..count).all(|n| used.contains(&n)), "{} skips an argument", code.key());
        }
    }

    #[test]
    fn messages_fill_their_arguments() {
        let d = Diagnostic::new(Code::MismatchedEndTag, 3..7, vec!["a".into(), "b".into()]);
        assert_eq!(d.message(), "The end tag </b> does not match the start tag <a>.");
        assert_eq!(d.severity(), Severity::Error);
        assert_eq!(Diagnostic::new(Code::NoRootElement, 0..0, vec![]).message(), "The document has no root element.");
        assert_eq!(Code::NestingTooDeep.severity(), Severity::Warning);
        let mut within = Diagnostic::new(Code::NoRootElement, 0..0, vec![]);
        within.within = Some("chap1".into());
        assert_eq!(within.message(), "The document has no root element (in the entity 'chap1').");
        // A missing argument leaves the placeholder visible rather than failing.
        assert_eq!(Diagnostic::new(Code::UnclosedElement, 0..1, vec![]).message(), "The element <{0}> is not closed.");
    }

    #[test]
    fn arguments_that_look_like_placeholders_stay_literal() {
        let d = Diagnostic::new(Code::MismatchedEndTag, 0..1, vec!["{1}".into(), "b".into()]);
        assert_eq!(d.message(), "The end tag </b> does not match the start tag <{1}>.");
        let d = Diagnostic::new(Code::MismatchedEndTag, 0..1, vec!["a".into(), "{0}".into()]);
        assert_eq!(d.message(), "The end tag </{0}> does not match the start tag <a>.");
    }
}
