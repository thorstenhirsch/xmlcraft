# xmlcraft-xquery

XQuery 3.1 for XmlCraft (layer L4, no UI, no I/O, compiles for the web). `xee` has XPath 3.1 but no XQuery, so this crate reads
XQuery itself and compiles it to `xee`'s intermediate representation; the vendored `xee-interpreter` runs it like an XPath
expression. The decision and the vendored patches it needs are in `docs/architecture.md` ▸ Query engines.

- `parse(query, &Options)` reads a module into the tree of `ast` (a byte span on every expression and clause, names resolved,
  types and node tests as `xee`'s own) or returns the first static error with its W3C code and place (`XPST0003` with the tokens
  that would have fitted). Deep nesting is an error, not a crash: the parser and the compiler stop when their recursion has taken 80 KiB and 96 KiB of the
  stack (measured, so the same on every platform); the tree is at most 40 deep; chains of operators that lean left, paths and FLWORs
  have at most 128 operators, steps and clauses; `or`/`and`/`||`/`union` chains and paths of axis steps are built balanced; chains
  and runs of clauses are compiled in loops; and a tree is dropped without recursion. A query too large for `xee`'s code generator
  is an error (XMLC0004).
- `evaluate(query, context, &Options)` compiles and runs a query, with an XML document as the context item when there is one.
  The result is described as XPath's is (`xmlcraft_query::ResultItem`): nodes of the document with their path and place, nodes
  the query built with neither (serialized). `Options::serialize` also writes the result with the XML, text, JSON or adaptive
  method. External variables come from `Options::variables`, documents `fn:doc` may open from `Options::documents` (nothing is
  read from files or the network). A run is stopped after `Options::max_steps` interpreter steps (`XMLC0001`).
- `check(query, &Options)` compiles without running.
- `profile(query, context, &Options, &Limits)` runs a query once on the engine's hook and returns an `XqueryProfile`: the
  profile of each part of the query (as `xmlcraft_query::profile` gives an XPath expression's), each declared function (calls,
  self cost while it is the innermost declared function running, total with recursion counted once, and what ran outside every
  function, so the self counts add up to the run) and each FLWOR clause (`inspect.rs` finds the clauses and their spans; hits are
  the items, tuples, groups or windows a clause saw, or its evaluations). Runaway recursion ends with the engine's call-depth
  error, loops at the instruction or time limit; the counts until then are kept.
- `debug(query, context, &Options, Settings)` starts a debugging session (`xmlcraft_query::debug::Debugger::start_program`, on
  its own thread; not on the web): stops at the parts of the query, breakpoints at offsets (an automation tool maps lines to
  them), the call stack of declared functions with their arguments, the variables in scope, the context item and the result so
  far.

The compiler gives every expression the span of its text and gives the engine's own lookups (`$env`, the function table) none, so
the profiler and the debugger see the query as written: a global variable is bound again where it is read, so it is counted and
shown there.
- **The XQuery Update Facility 3.0** (M7.24). `update.rs` classifies expressions (simple or updating, the static errors XUST0001,
  0003, 0026, 0032, 0033, 0034) and rewrites updating expressions into ones that return a pair `[value, pending update list]`,
  calling the `xqi:upd-*` functions of `update_prelude.rs` (compiled only for queries that use the Update Facility), which make the
  update primitives with the checks of §5. `pul.rs` decodes a list, checks it (§8.2.1: XUDY0015/16/17, 0021, 0023, 0024) and
  applies it to a tree in the order of §8.2.3; `copy … modify` applies its list to its copies through `fn:xmlcraft-host` (vendored
  patch 9). `update(query, context, &Options)` runs an updating query and gives its changes as minimal edits of the context
  document's text (`edits.rs`: name tokens for a rename, the bytes inside the quotes for an attribute value, the node's bytes
  for delete and replace, the document's line ending and indentation where the layout is obvious), each change with a
  before/after excerpt where it has a range in the text (one inside a node another change replaces or deletes, or in a node the
  query built, has no range and empty excerpts, and says why in its note); it checks that the edited text, read again, gives the
  tree the updates give (else XMLC0009, nothing changes). `update_tree` applies the list to the tree and serializes it (tests). `run` compiles a query once and evaluates it or, when it is updating, gives its changes as `update` does (the engine's worker uses it). `evaluate` refuses an updating query (XMLC0007), `update` a
  simple one (XMLC0008); `fn:put`, revalidation other than `skip` and updating function items are refused (XMLC0005, XUST0026).
- **Library modules** (M7.25, XQuery 3.1 §4.12 and §5). `modules.rs` loads what a query imports through a `ModuleResolver`
  (`Options::modules`; the crate does no I/O: the engine reads modules through the resolver, the QT3 runner and the tests from
  memory with `MemoryModules`), location hints joined to the importing module's location (`Options::location` for the main
  module). Loading is iterative with a seen-set and bounded (64 modules, import depth 16, 32 MiB; XMLC0010); a module that is not
  found, is not a library or is of another namespace is XQST0059. The libraries are compiled with the main module as one unit,
  each with its own prefixes, defaults and imports (`compile.rs` ▸ `UnitScope`): a module sees its own declarations and the
  public ones of the modules it imports (`%private` ones are XPST0017/XPST0008 to others); XQST0048, XQST0047, XQST0088,
  XQST0034/0049 and XQST0106/0116 are checked, and an error in a library names the module and its line. Cyclic imports are
  allowed (XQuery 3.0 dropped the module-level XQST0093); globals are initialized after what they read (a topological order of
  their references), and globals left in a cycle are read through a guard that raises XQDY0054 when one is read before it is set.
  Library code carries no spans, so the debugger and profiler do not stop in it. A library that uses the Update Facility is
  refused (XMLC0005). A library module run alone is XPST0003 with a message that says to import it.
- `highlight::highlight_line(line, mode)` colours a line of a query (keywords, strings, comments, variables, numbers, the tags of
  direct constructors), carrying comments, strings and tags over to the next line: what the editor colours `.xq` documents with.
- `prelude.rs` holds helper functions in XQuery (keys, sort passes, grouping, windows, constructor checks) compiled with every
  query in an internal namespace.

`evaluate_and_check(query, context, &Options, &[Check])` runs a query and judges its result by expressions over `$result` or by its XML serialization (what `cargo xtask conformance xquery` runs QT3 with).

Tests: `tests/modules.rs` (library modules: visibility, resolution, the static errors, cycles, bounds), `tests/update_static.rs`, `tests/update_eval.rs` (each primitive and error, the order of application, copy/modify) and `tests/update_text.rs` (the edits, and the property that they give the updated tree and touch only the targets); `tests/eval.rs` (the prolog, recursion and its bound, external variables, `order by` with every modifier and stability, `group by`, `count`, positions and `allowing empty`, tumbling and sliding windows, `switch`, `typeswitch`, `try`/`catch` with the error variables and the uncatchable step budget, string constructors, unsupported features refused with their codes, `fn:doc` from the options only, results with paths and places, serialization, the step budget, run errors with places; the deepest accepted queries on a 2 MB stack; property: no mutated query panics), `tests/constructors.rs` (direct and computed constructors, boundary whitespace, namespaces and prefixes, copied content, document children and flattened arrays, the content and name errors), Tests: `tests/parse.rs` (every construct of the grammar, written from the specification's prose; static errors with their codes; places and expected tokens of syntax errors; spans nested in their parents and parsing again; the limits; properties: no input and no mutation of a valid query panics), `tests/slice.rs` (XPath through XQuery, a FLWOR, a direct constructor, error codes and places), `tests/profile.rs` (hits and places of clauses and functions, counts that add up, try/catch, windows, groups, constructors, runaway queries, a global variable read where it is read), `tests/debug.rs` (breakpoints in functions with arguments and the call stack, stepping over a call, FLWOR variables and the result so far, line and signature breakpoints, engine helpers left out of the call stack, runaway queries, errors).
