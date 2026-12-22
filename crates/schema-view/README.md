# xmlcraft-schema-view

Content-model diagrams and documentation of XML Schemas. Layer L4: no UI, no files, no network; compiles for the web.

- `SchemaSet` indexes the named components of the documents of a schema as `xmlcraft_xsd::load` gives them: redefinitions and
  overrides stand, chameleon includes take their includer's namespace. It works on the documents rather than the assembled schema,
  so group references, attribute groups, extensions and annotations stay visible, and a schema that does not assemble can still be
  looked at.
- `build(set, roots, state)` makes a `Diagram`: elements, attributes, sequence, choice and all, group references, base types,
  wildcards and types, each with its occurrence, type, facet summary, documentation and places (where it is declared and used).
- `reveal(set, roots, state, path)` opens the way to the element a path of names points at (for following a document).
- `info(set, component, state, key, xsi_type)` says what the schema says about one node: the type and what it is derived from, the
  facets of every step, allowed values, content model, attributes, documentation and places; `attribute_info` and
  `attribute_written_at` the same for an attribute. The walk up a type is bounded, so a type derived from itself has an answer.
- `layout::layout` places the boxes of a tree from left to right; `svg::to_svg` draws them (light, dark or as the viewer
  prefers). `documentation` writes one HTML file about a whole schema.

## Bounds

Nothing is expanded without end: a node opens on its own only down to `ViewState::depth` element levels and never when it leads
back into something it is inside; a diagram has at most `ViewState::max_nodes` nodes (the upper levels are complete), a tree is at
most 128 deep, at most 32 element levels are followed, 20,000 components are indexed, and documentation stops at
`DocOptions::max_components` / `max_bytes` and says what it left out. Everything from the schema is cut to a length and escaped;
the pictures and the page have no scripts and refer to nothing outside (the page's Content-Security-Policy says so).

## Not here

Editing through the diagram, DTD diagrams, identity constraints and assertions drawn as such (they are listed in the details),
and other layouts than the left-to-right tree.
