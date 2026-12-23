# xmlcraft-relaxng

RELAX NG validation (layer L3, no UI, no I/O, compiles for the web). It implements the OASIS specifications of 2001 (RELAX NG, the
compact syntax, the DTD compatibility specification and the guidelines for XML Schema datatypes), with James Clark's published
derivative algorithm.

- `compile(text, location, syntax, loader)` reads a schema in the XML or the compact syntax, the documents it names with `include`
  (with overrides) and `externalRef` (through `Loader`; `ResolvingLoader` asks the resolver), simplifies it and checks the restrictions
  of the specification. It gives a `Schema`, or `SchemaError`s with the document and the byte range.
- `Schema::validate(tree)` validates a parsed document and gives `Problem`s with a byte range and a message that says what was
  expected.
- `compact_syntax_errors(text)` is what is wrong with a `.rnc` text as text (for showing while it is typed), and `highlight` colours it
  a line at a time.
- Datatype libraries: the built-in one (`string`, `token`), XML Schema Part 2 (from `xmlcraft-datatypes`, with the facets as
  parameters) and the DTD compatibility `ID`, `IDREF` and `IDREFS`, whose uniqueness and references are checked. Any other library
  makes the schema an error.
- Recovery, so that one mistake does not hide the next: an element that comes too early is taken as if what was missing were optional;
  an unknown one is checked against the definition of that name, or skipped; wrong values and missing attributes are taken as given.
- Bounds: 256 documents and 16 MiB of them per schema, patterns nested at most 400 deep in the schema and references expanded at most
  800 deep, a million patterns, 100 million derivative steps per document, 1,000 problems. Past a bound the schema or the document is
  refused with a message.

Conformance is measured by `cargo xtask conformance relaxng` (James Clark's `spectest.xml` and `compacttest.xml`, fetched, not
committed), with the known failures in `xtask/baselines/relaxng.txt`.

Not done: the DTD compatibility specification's default attribute values and annotations (`a:defaultValue`, `a:documentation` are
read past), its compatibility restrictions on schemas (IDs are checked where the element and attribute names give one type), attribute
defaults that a document's DTD supplies, and entities whose replacement text has markup (their text is taken as unknown).
