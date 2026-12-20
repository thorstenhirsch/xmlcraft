# xmlcraft-grammar

The grammar model that DTDs and XML Schemas compile into (layer L2, no UI, no I/O, compiles for the web). This first part is the content
model: what a parent element may contain, as an automaton that validation, completion and sample generation all ask.

- `Particle` is a content model as it is written: a `Term` (an element with a `Name`, or a wildcard with a `NamespaceConstraint`), a
  sequence or a choice of particles, each with `Occurs { min, max }`. Every term carries a `token`, the caller's own number for the
  declaration it stands for; it comes back with every step.
- `Automaton::compile(&particle)` builds a Glushkov (position) automaton. A counted occurrence is unrolled into copies while they hold
  at most `UNROLL_UP_TO` (1,000) positions; a larger one is *counted*: compiled once, with a counter, and each edge says which counted
  particles it leaves (each must have reached its minimum), whether it starts another occurrence (below the maximum) and which it
  enters. A state is then a set of configurations (a position and its counters), at most `MAX_CONFIGURATIONS`; `maxOccurs="1000000"`
  costs one position and is read exactly. A count of a count that occurs at most once each time is merged into one
  (`(x{0,n}){0,m}` is `x{0,n*m}`). A model of more than `MAX_POSITIONS` (100,000) positions, one that nests deeper than `MAX_DEPTH`
  (256), one whose construction takes more than `MAX_WORK`, and a count with `min` over `max` are errors (`CompileError`), not a
  hang. Positions that cannot be reached or cannot lead to the end are dropped.
- Reading the children of an element: `start()`, then `step(&state, &name)` for each child, which says which particle took it (its
  `token`) or refuses it, and `is_accepting(&state)` at the end. A deterministic model is at one position all the way
  (`State::alternatives()`); one that is not is read at several, so it is still read right.
- `expected(&state)` says what may come next, each with `mandatory` set when the content cannot be finished without it (every way on
  passes through it; worked out where there are at most 32 different things to choose from, on the positions alone, so with counters it
  can miss what is mandatory but never claims what is not). `shortest_completion(&state)` is the shortest way to finish what was read,
  with the tokens of its particles (searched over at most `MAX_SEARCH` configurations: a minimum of a million gives none).
- `check_deterministic()` is "Unique Particle Attribution" (XML Schema) and the determinism rule of XML 1.0: two particles that can take
  the same element are an `Ambiguity` naming both tokens. Wildcards compete with the elements they let in and with each other. The
  copies of one counted particle are one particle and do not compete (cos-nonambig asks for the particle); leaving a count of exactly
  `n` and starting another occurrence of it never compete.
- Not here yet: the `all` group of XML Schema (the XSD compiler matches it with slots of its own), and the declarations themselves
  (elements, attributes, types, entities), which arrive with the DTD and XSD compilers.

Tests: `tests/automaton.rs` (behaviour, limits) and `tests/reference.rs`, which checks the automaton against a matcher written from the
meaning of a content model (the places where a particle can end, counting by iteration) on random models and words: acceptance, which
prefixes can still be completed, what is expected and mandatory, the shortest completion, and one particle for a deterministic model,
both with the counts unrolled and with every count other than `?`, `*` and `+` counted.
