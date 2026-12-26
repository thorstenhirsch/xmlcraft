# xmlcraft-infer

An XML Schema or a DTD generated from one or more documents, and each of the two written as the other (layer L4, no UI, no I/O,
compiles for the web).

- `infer(documents, &Options) -> Result<Generated, InferError>`: the documents must be well-formed; the result is a list of files. An
  XML Schema is one file per namespace (`schema.xsd` when there is one; otherwise named after the namespaces, importing each other), a DTD is
  one file (`schema.dtd`).
- **Layouts** of an XML Schema: *Russian doll* (roots are global, the rest is declared inside the parents; an element that is a root, has
  more than one parent or is in another namespace than its parent is global and referred to, which also keeps a recursive element finite),
  *Salami slice* (every element global, every use a reference) and *Venetian blind* (a named complex type for each element that has
  attributes or children, local elements of those types, global elements for the roots and for other namespaces).
- **Content models** (`content.rs`): for each element, the names of its children are put in a sequence of *factors*, each a choice of
  names repeated between a least and a most number of times. The order is the transitive closure of "an `a` comes before a `b` in some
  element"; names that come before each other are one factor (`(a|b)+`), names that never occur together are alternatives (`(a|b)`), the
  bounds are the least and greatest number of the factor's names in one element. Every name is in one factor, so the model is deterministic
  (no Unique Particle Attribution problem), and every element of the documents matches: **a schema inferred from documents validates
  each of them** (a property test over random documents, every layout, every option set, and the DTD). A least number of occurrences above
  one is never claimed, whatever was seen. More than 64 different child names in one kind of element give "any of them, any number of
  times".
- **Values** (`values.rs`): the narrowest of boolean (`true` and `false`; 0 and 1 are numbers), integer, decimal, double, date,
  dateTime and time that all the values are lexical forms of, else string; at most 512 different values are kept (past that they are still
  counted and still decide the type). A few values (default: at most 10, each seen at least twice; never booleans, never long values) are an
  enumeration.
- **Attributes** are required when every element of that name has them. Attributes of the schema-instance namespace are read by the
  validator and not declared in an XML Schema; the `xml:` ones (`lang`, `space`, `base`, `id`) are referred to through `xml.xsd`; other
  namespaced attributes are global declarations in their namespace's schema. In a DTD every attribute that was written is declared,
  namespace declarations included, and `xml:space` has the type a valid document must give it.
- **Mixed content** (text next to child elements) is `mixed="true"` with a repeated choice of the children (XSD) and `(#PCDATA|a|b)*` (DTD).
- Not inferred: keys and keyrefs, `xs:all`, derived types, patterns and length facets, `xsi:type`, DTD ID/IDREF/NMTOKEN types and entities.
- Bounds: 256 MiB of documents in a run, 10,000 different counts of children per element name, 2,000,000 elements per document, elements
  nested at most 256 deep.

## Translating between grammar languages (`translate`)

- `dtd_to_xsd(&Dtd, root)`: every element a global declaration and every use a reference. A fixed `xmlns` (or `xmlns:p` for the
  prefix of the first element) is the target namespace; `xml:*` attributes are referred to through `xml.xsd`; names of another
  namespace are let in by `##other` wildcards. Default values have their references replaced.
- `xsd_to_dtd(&Schema)`: one declaration for each element name, written as documents write it (one namespace: the default one;
  more, or elements without one as well: prefixes `t`, `t2`, …). Substitution groups are choices; counts are written out up to 8,
  nested so that reading never has to guess; declarations of one name are merged into what lets in either.
- `xsd_to_json_schema(&Schema)`: the JSON Schema (2020-12) of the JSON that Convert writes for the schema's documents, with
  numbers and booleans typed. Named types are `$defs`; a name that may occur more than once is one item or an array.
- `json_schema_to_xsd(text)`: the XML Schema of the XML that Convert writes for the JSON Schema's instances. Definitions become
  named types (a second one, `…_or_null`, where an empty element is also allowed); the root is the single required property,
  else `root`.
- All give `Translated { text, notes }`: what the other language cannot say, which is also written as comments at the top. The
  engine (`schema_convert`) reads the grammar with its included files, refuses one with errors, and reads the result back.
