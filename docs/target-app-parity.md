# XmlCraft parity with the leading commercial XML editors

> **Last reviewed:** 2026-12-12 · **Last updated:** 2026-12-12 · **Change:** M10.13: XSD 1.1, slice 1 (the version switch, conditional inclusion, the 1.1 built-in types and lexical spaces); the new suite `cargo xtask conformance xsdtests11` measures it, 96.79% → 97.78%; both xsdtests runners now read every schema document a test lists (xsdtests 99.09% → 99.16%); `xsd.version-1-1` planned → partial (136 partial, 47.4% weighted). Before that, M10.12: Replace in Files (Tools ▸ Replace in Files…, the Search window's Replace field with mode-dependent hints and group help, per-hit, per-file and Replace all with a confirmation; `files_replace`); `editor.find-in-files` stays partial with new evidence and a new Missing list. Before that, M9.21: the first third-party measurement of the e-invoice rules, KoSIT's XRechnung tests (`cargo xtask conformance einvoice`: testsuite 2026-08-31 valid 82 of 86, the XRechnung Schematron 2.6.0 unit tests' rules reported 952 of 954 and kept quiet 839 of 839), after one engine fix (a predicate giving several nodes was XPTY0004; vendored patch 11), which also fixes 8 QT3 predicate tests (91.23% → 91.27%); no feature changes status. Before that: `query.xquery` stays partial with XQuery library modules across files (M7.25), a Context for `.xq` documents (M7.26) and completion, hover and Go to Definition in queries (M7.27; also in `query.xpath-completion` and `editor.hover-info`); QT3 90.69% → 91.23% (module import is in scope now); no feature changes status (23 shipped and 135 partial of 192 counted, 47.1% weighted). What moved before it is in the revision history. · **Target:** the leading commercial XML editors (public documentation)

The authoritative assessment of how close XmlCraft is to the leading commercial XML editors. [ROADMAP.md](../ROADMAP.md) summarizes it and [gaps.md](gaps.md) lists every shortfall.

**Scope.** Parity means the *desktop editing* feature set. Out of scope and tracked as `na` in `parity/features.toml` (8 entries, excluded from every percentage): the COM/ActiveX API, Visual Studio and Eclipse plug-ins, the vendor's server product, the vendor's AI add-on, database connectors, the vendor's forms-based editing view, code generation and archive views. Since 2026-11-05 XBRL and the WSDL/SOAP client are in scope (M8, M9).

## Headline

| | Value | Kind |
|---|---|---|
| **Feature breadth**, unweighted | **12.0%** shipped, 47.4% with partial counted half (23 shipped + 136 partial of 192 counted; 63 P0, 64 P1, 56 P2, 9 P3) | measured (`cargo xtask parity` arithmetic, 2026-12-12) |
| Must-have (P0) features | 22.2% shipped, 59.5% weighted (14 shipped + 47 partial of 63) | measured |
| W3C xmlconf, not-well-formed | **100%** (1017 of 1017 applicable tests) | measured (`cargo xtask conformance xmlconf`, 2026-10-28) |
| W3C xmlconf, valid and invalid | **100%** (721 of 721 valid, 227 of 227 invalid): a valid document has no well-formedness or validity error, an invalid one is well-formed and has at least one validity error (which one is not compared; 73 of the 227 are documents with no DOCTYPE, invalid because there is nothing to validate against) | measured (same run) |
| W3C xsdtests (XSD 1.0) | **99.2%** (38,116 of 38,438 accepted tests: schemas 98.5%, instances 99.5%) | measured (`cargo xtask conformance xsdtests`, 2026-12-12) |
| W3C xsdtests (XSD 1.1, w3c/xsdtests at 7bc3365) | **97.8%** (40,462 of 41,382 accepted and stable tests for a 1.1 processor: schemas 97.3%, instances 98.1%) | measured (`cargo xtask conformance xsdtests11`, 2026-12-12) |
| W3C QT3 (XQuery 3.1, `prod/` and `fn/`, cases in scope) | **91.3%** (18,891 of 20,699; fn 89.28%, prod 93.02%; 2,643 skipped as out of scope) | measured (`cargo xtask conformance xquery`, 2026-12-11) |
| YAML Test Suite (data-2022-01-17, 402 cases) | **100%** of each check: 308 of 308 valid cases read with no error, 94 of 94 invalid ones reported, 279 of 279 cases with `in.json` read to its data (256 one-document, 23 multi-document or empty), 402 of 402 with every place between characters; the event stream is not compared | measured (`cargo xtask conformance yaml`, 2026-12-06) |
| KoSIT XRechnung tests (testsuite 2026-08-31, 86 valid invoices; XRechnung Schematron 2.6.0 unit tests, 1,108 xmute instructions) | testsuite **95.3%** valid (82 of 86: every stage passes, every rule evaluated); unit tests: the rule an instruction says must fire is reported **99.8%** (952 of 954), the rule it says must stay quiet is quiet **100%** (839 of 839); 2 not evaluated | measured (`cargo xtask conformance einvoice`, 2026-12-11) |
| Verdict agreement with `xmllint` | not measured | arrives with M2 (`cargo xtask oracle`) |
| **Stage** | **pre-alpha** | |

## How this is measured

- **Feature breadth** is arithmetic over `parity/features.toml`: each feature has a tier (P0–P3), a status (`planned`, `partial`, `shipped`, `na`) and, for `shipped`, evidence that names a passing test. `cargo xtask parity` rejects claims whose commands, tools or tests do not exist.
- **Conformance** is the pass rate of the W3C and OASIS suites, the JSON Schema Test Suite, the YAML Test Suite and KoSIT's XRechnung tests, pinned by commit or release and fetched by `cargo xtask conformance`. The ratchet lists every known failure in `xtask/baselines/`; the pass-rate tables here are copied from the command's output whenever the baseline changes (the valid and invalid totals cannot be derived from the baseline, which lists failures only).
- **"Shipped" means exists and tested**, not "as good as the leading commercial XML editor".

## W3C XML Schema Test Suite (xsdtests, 2007 release for XML Schema 1.0)

`cargo xtask conformance xsdtests [--fetch]` builds the schema of each test group through the same loader and assembler the app uses, from every document its `schemaDocument` elements list (xsts.xsd: "the schema for the test is constructed from the set"; several are brought in by a schema document made for the purpose that includes the ones without a target namespace and imports the others; until M10.13 only the first was read), validates each instance against it, and compares with the verdicts the working group accepted (tests that were queried, or are neither valid nor invalid, are left out, and so is the group `schZ012_a`, which tests that file URLs are compared case-insensitively and whose verdict is the file system's (a file by another case is that file on a Mac or on Windows and none on Linux): 982). A schema test passes when the schema has an error exactly when the suite says it is invalid; an instance test, when the instance has an error exactly when the suite says it is invalid.

| Contributor | Schema tests | Instance tests |
|---|---:|---:|
| NIST (datatypes) | 3938 of 3938 | 19142 of 19142 |
| Sun | 677 of 679 | 903 of 919 |
| Microsoft | 8904 of 9110 | 4552 of 4650 |
| **All** | **13519 of 13727 (98.5%)** | **24597 of 24711 (99.5%)** |

The 322 that fail are listed in `xtask/baselines/xsdtests.txt` (349 before every listed schema document was read, M10.13: 28 tests that need the second document pass, and `msMeta/Schema_w3c.xml#schA5/schA5.i` fails, an instance the 2007 release calls invalid only because the processor is to use the document its `xsi:schemaLocation` names, which the runner does not, and whose verdict the working group later queried and made indeterminate (bug 4131); 682 before `xs:redefine` was applied and restrictions were checked against their bases, M3.19 and M3.20); a new failure fails the run, and so does one that is fixed and still listed. Three of them are verdicts of the suite that the specification contradicts (`mgO013` and its instance, `particlesZ001`). What they are is in [gaps.md](gaps.md) (gap 21).

## W3C XML Schema Test Suite for XSD 1.1 (xsdtests11, w3c/xsdtests)

`cargo xtask conformance xsdtests11 [--fetch]` runs the working group's suite as it stands in the `w3c/xsdtests` repository, pinned to commit `7bc3365c652a322f3d762021b3879eb92dae7e30` by URL and SHA-256 (W3C Document License; fetched into `conformance/`, never committed), the way `xsdtests` runs the 2007 release, with the schema read as XSD 1.1 (`load_with(…, Some(V1_1))`). The suite's version tokens (xsts.xsd) choose the tests: a test set, group or test with a `version` attribute is run when one of its tokens is one this processor has (`1.1`, `full-xpath-in-CTA`, `comments-and-PIs-excluded`, `CTR-all-compile`, `XML-1.0`, `XML-1.0-5e`, `Unicode_6.0.0`), and of several `expected` verdicts the one for those tokens is taken, else the one with no version. Tests whose status is neither accepted nor stable, or that are neither valid nor invalid, are left out (353 with the ones for other versions). Passing is judged as for `xsdtests`; a construct that is not supported yet makes every instance invalid (`cvc.unsupported-1-1`), so a test that expects valid fails rather than passing by accident.

| Contributor | Schema tests | Instance tests |
|---|---:|---:|
| NIST (datatypes) | 3953 of 3953 | 19217 of 19217 |
| Microsoft | 9451 of 9653 | 4600 of 4646 |
| Sun | 672 of 677 | 901 of 917 |
| IBM | 441 of 515 | 273 of 404 |
| Saxonica | 372 of 504 | 556 of 870 |
| Oracle | 9 of 9 | 17 of 17 |
| **All** | **14898 of 15311 (97.3%)** | **25564 of 26071 (98.1%)** |

Before slice 1 (M10.13), with the schema read as 1.0, it was 96.79% (40,053 of 41,382; 1,329 failures); the version switch made it 97.28% and conditional inclusion with the 1.1 built-in types 97.67%; reading every document a schema test lists (as for xsdtests) made it 97.78% (40,462). The 920 that fail are listed in `xtask/baselines/xsdtests11.txt`: about 330 in the test sets of the features of slice 2 (wildcards, open content, `xs:all`, `xs:override`, default attributes), about 170 in those of slice 3 (assertions and type alternatives), about 90 on ID and IDREF, and the rest shared with the 1.0 gaps (gap 21). What is missing is in [gaps.md](gaps.md) (gap 9).

## JSON Schema Test Suite (release 1.039, required tests)

Fetched by `cargo xtask conformance jsonschema --fetch` (MIT licence, never committed), pinned by URL and SHA-256. A test passes when the validator says what the suite says.

| Draft | Passed |
|---|---|
| 04 | 618 of 618 |
| 06 | 841 of 841 |
| 07 | 929 of 929 |
| 2019-09 | 1260 of 1261 |
| 2020-12 | 1300 of 1301 |
| **All** | **4948 of 4950 (99.96%)** |

The 2 that fail are in `xtask/baselines/jsonschema.txt`: they need a custom vocabulary (`$vocabulary`). The meta-schemas are bundled (M5.10), which is what ten more tests asked for. The optional tests (`format`, ECMAScript regular expressions, big numbers) are not run yet.

## YAML Test Suite (data release 2022-01-17)

`cargo xtask conformance yaml [--fetch]` downloads the yaml-test-suite data release `data-2022-01-17` (`github.com/yaml/yaml-test-suite`, MIT licence, the latest data tag; pinned by URL and SHA-256, never committed) and runs every case (a folder with `in.yaml`; 402, counting the numbered cases of a folder with several) through `xmlcraft_yaml_syntax::parse`, the reader behind the editor's problems, outline, conversion and JSON Schema checks. A panic is the case's failure.

| Check | Passed | What passes |
|---|---|---|
| `accept` | 308 of 308 | a case without `error` reads with no problem of severity error (a repeated key is a warning in the editor, so it does not count) |
| `reject` | 94 of 94 | a case with `error` gives a problem of severity error |
| `json` | 256 of 256 | a one-document stream (one `+DOC` in `test.event`) reads to the value of `in.json`: the same kinds, strings, numbers by value, mappings with the same keys in any order |
| `stream` | 23 of 23 | a stream of several documents, or of none, reads to one value of `in.json` per document |
| `spans` | 402 of 402 | every value, key and problem of every case is a range of the text between characters |
| **All** | **1083 of 1083 (100%)** | |

29 valid cases have no `in.json` (mostly empty or null keys and keys that are collections, which JSON cannot write) and their data is not compared. Numbers are compared exactly (as decimal digits and a power of ten, so `1.0` is `1` and `9007199254740993` is not `9007199254740992`), and a key that a mapping repeats is compared value by value. An `in.json` the runner cannot read as one value per document of `test.event` fails its case (it is listed, never skipped). The baseline `xtask/baselines/yaml.txt` is empty. The reader is `saphyr-parser` 0.4 underneath, with our layer for spans, scalars (the YAML 1.2 core schema), aliases, merge keys and streams; nothing in it needed a fix to get here. Not measured: the event stream (`test.event`: anchors, tags, scalar styles and document markers as events; the reader keeps only the value tree, and the formatter compares readings by a fingerprint of the events), where an error is reported (the suite does not say), the output tests (`out.yaml`, `emit.yaml`), and YAML 1.1.

## E-invoice rules (EN 16931, XRechnung)

`einvoice_validate` (`xmlcraft_einvoice::validate`) checks an invoice in stages: well-formedness, detection, the XML Schema of its syntax (UBL 2.1, UN/CEFACT CII D16B), the CEN EN 16931 Schematron 1.3.17 for that syntax, and the XRechnung Schematron 2.6.0 (XRechnung 3.0.2) when the document claims XRechnung. The rules are the publishers' Schematron sources, evaluated by `xmlcraft-schematron` on the `xee` XPath 3.1 engine (the XSLT functions of the rule sets are turned into XPath inline functions). `cargo test -p xmlcraft-einvoice --test coverage -- --ignored --nocapture` measures, per rule set, how many assertions exist, how many the engine compiles, and how they come out on the synthetic XRechnung fixtures (`crates/einvoice/tests/fixtures`), measured 2026-11-11:

| Rule set | Assertions | Compile | On the fixture: fired / passed / failed / not fired / not evaluated |
|---|---:|---:|---|
| EN 16931 UBL 1.3.17 | 982 | 982 | 863 / 863 / 0 / 119 / 0 |
| EN 16931 CII 1.3.17 | 810 | 810 | 623 / 623 / 0 / 187 / 0 |
| XRechnung 2.6.0, UBL (14 XSLT functions, all translated) | 77 | 77 | 35 / 35 / 0 / 42 / 0 |
| XRechnung 2.6.0, CII (14 XSLT functions, all translated) | 74 | 74 | 37 / 37 / 0 / 37 / 0 |

Broken variants of the fixtures are reported with exactly the rules they break, at the element they are about (BR-CO-15 wrong total, BR-DE-15 no buyer reference, BR-S-02 and BR-DE-16 no seller VAT identifier, BR-DE-1 no payment instructions, BR-CL-01 a wrong type code; `crates/einvoice/tests/validate.rs`). **Agreement with the reference implementation** (M9.17, measured 2026-11-18 with `cargo xtask einvoice-oracle`, run locally; CI has no Saxon): the CEN and KoSIT releases also ship their rules compiled to XSLT (`en16931-cii-1.3.17.zip`, `en16931-ubl-1.3.17.zip`, `xrechnung-3.0.2-schematron-2.6.0.zip`, the same releases the bundled `.sch` come from). Saxon-HE 12.9 runs them over 61 invoices, the 9 well-formed fixtures (the Factur-X profiles BASIC, EN 16931, EXTENDED, XRECHNUNG in CII, a smaller XRechnung CII invoice, XRechnung and EN 16931 in UBL; MINIMUM and BASIC WL have no EN 16931 rules) and 52 broken variants (30 CII, 22 UBL: wrong line, tax, grand and payable totals, missing seller VAT identifier, buyer name, currency, payment means, buyer reference, seller contact or endpoint, bad currency, type, country, payment means and unit codes, VAT category mismatches and exemptions, impossible dates and date formats, negative prices and allowances, a duplicate line id, an allowance without a reason, a bad IBAN, too many decimals), and the failed assertions and successful reports are compared with `einvoice_validate`'s by rule id and location. Before: the findings agreed in all 114 rule-set runs (41 distinct rules fired), but in the 31 CII invoices with a document allowance XmlCraft could not evaluate PEPPOL-EN16931-R040, which Saxon passes: the engine evaluated both operands of `or`, and the right one is a type error when the left one has already decided. After the fix (`or` and `and` short-circuit from left to right, as XPath 1.0 defines them; `xmlcraft-schematron`): 114 of 114 runs agree, no check unevaluated. Not compared: messages and flags; not measured here: the rules no invoice of this set reaches (credit notes, VAT categories other than S, Z and E, charges, the extension and CVD profiles). How to run it: download Saxon-HE (`net.sf.saxon:Saxon-HE` from Maven Central, with `org.xmlresolver:xmlresolver` and its `-data` jar) and unpack the three release archives into one directory, then `SAXON_JAR=<saxon jar>:<xmlresolver jars> EINVOICE_XSLT_DIR=<dir> cargo xtask einvoice-oracle [--out DIR]`; without them the command says it is skipped.

**KoSIT's XRechnung tests** (M9.21, measured 2026-12-11 with `cargo xtask conformance einvoice [--fetch] [--verbose] [--write]`, ratcheted in `xtask/baselines/einvoice.txt`, the `einvoice` job of the Conformance workflow). Two sets by KoSIT, both Apache-2.0, pinned by URL and SHA-256, fetched into `conformance/` and never committed: the **XRechnung testsuite** release `v2026-08-31` (`xrechnung-3.0.2-testsuite-2026-08-31.zip`, published with the XRechnung Schematron 2.6.0 that ships; 86 invoices in UBL and CII: the business cases, the extension cases, the comprehensive and minimal technical cases and the CVD case), all of them valid, since the suite has no invalid instances and names no rules; and the **unit tests of the XRechnung Schematron** at tag `v2.6.0` (`test/instances`: 354 UBL invoice, UBL credit note and CII files with 1,108 XML-MutaTe instructions). Each instruction (`<?xmute mutator="…" schematron-invalid="xrubl:BR-DE-18" …?>`) makes variants of its document by changing the element after it, as XML-MutaTe's documentation describes the mutators (`identity`, `remove` an element or attribute, `empty`, `code` with each of `values`, `whitespace`; the runner implements them, and stands a fixed mix of space, tab and newline for the random whitespace), and names the rules each variant must break and those it must keep; 1,592 distinct variants. The testsuite runs `einvoice_validate` with its defaults; a unit-test variant runs the rule stages its instruction names (the XRechnung rules), since only named rules are judged.

| Measure | Result | What it is |
|---|---|---|
| valid | **82 / 86** (95.3%) | a testsuite invoice is recognised, its XML Schema, EN 16931 and XRechnung stages all pass and every check was evaluated |
| fires | **952 / 954** (99.8%) | a rule named in `schematron-invalid` is reported for the variant |
| quiet | **839 / 839** (100%) | a rule named in `schematron-valid` is not reported |
| not evaluated | 2 (counted as failures) | the two `fires` failures |

A rule the engine did not evaluate (a check that could not be compiled or run, a stage that did not run, a list cut short) is never a pass: it is counted on its own and its baseline line ends in `not evaluated`; a rule an instruction names that the bundled rules lack is a failure too, and a panic is the document's failure. Before: 70 of 86 valid, because the engine raised XPTY0004 for a predicate giving several nodes (`cac:TaxTotal[cac:TaxSubtotal]` with two subtotals), so PEPPOL-EN16931-R053 was not evaluated on the 12 UBL invoices whose tax total has several subtotals; fixed in the vendored interpreter (patch 11: a predicate is a position only when it is one numeric value, XPath 3.1 §3.3.2). The 6 known failures: (1) the CVD invoice in UBL and in CII fails CEN BR-CL-13 for the classification scheme `CVD`, the extension invoice 04.05a (CII, DiGA) fails CEN BR-CL-10 for the identifier schemes `XR01`/`XR03`, and the extension invoice 05.01a (UBL, third-party payment) fails CEN BR-CO-16: for these profiles the XRechnung rules carry their own versions of these checks (BR-TMP-CVD-01 with the code `CVD`, the ISO 6523 list with `XR01`–`XR03`, BR-DEX-09 with the third-party amount), but `einvoice_validate` still runs the CEN originals in the EN 16931 stage, so a valid extension or CVD invoice is reported invalid; (2) two UBL variants that change the `CustomizationID` itself (BR-DE-21) are not evaluated: the document then no longer claims XRechnung, so the XRechnung stage does not run. Time: 258 s on 4 threads of a laptop for 1,678 validations (a debug build of `xtask`, as CI runs it); a testsuite invoice takes 6.8 s on average with every stage (12.3 s at most, the CVD invoice), and most of it is compiling the rules' XPath again for every document. Not measured: messages, flags and locations (agreement with Saxon above covers those on synthetic invoices), the EN 16931 rules on their own (CEN publishes no labelled instances), Peppol BIS Billing 3 (not bundled), and the XRechnung credit-note business cases (the testsuite has none; the unit tests have 93 credit-note files).

## E-invoice PDFs (PDF/A-3b, Factur-X)

`einvoice_render_pdf` writes a PDF that says it is PDF/A-3b and, for CII, a Factur-X / ZUGFeRD hybrid. No validator runs when a file is made. `cargo xtask pdf-oracle` (M9.16) renders a fixed set and checks it with veraPDF (the greenfield CLI: `VERAPDF=<install>/bin/cli-<version>.jar`; headless install with `java -jar verapdf-izpack-installer-<version>.jar auto-install.xml`) and Mustang (`MUSTANG_JAR=Mustang-CLI-<version>.jar` from the GitHub releases of ZUGFeRD/mustangproject; `--action validate` runs veraPDF and the Factur-X XMP and XML checks); without them it says it is skipped. Measured 2026-11-18 with veraPDF 1.30.4 and Mustang 2.26.0:

| Fixture (templates `de` and `en`) | veraPDF PDF/A-3b | veraPDF auto-detected | Mustang `validate` |
|---|---|---|---|
| CII MINIMUM, BASIC WL, BASIC, EN 16931, EXTENDED, XRECHNUNG, a smaller XRechnung | pass (14 files) | pass | valid (14) |
| CII EN 16931, 300 lines (several pages) | pass (2) | pass | valid (2) |
| CII EN 16931 with characters Inter lacks (CJK, emoji) | before: fail, 6.2.11.8 (`.notdef` shown); after: pass (2) | pass | valid (2) |
| UBL XRechnung, UBL EN 16931 | pass (4) | pass | n/a: Factur-X is CII only, so Mustang reports no hybrid, by design |

Once by hand: output intents from the macOS Generic CMYK, Generic Gray and sRGB profiles (`icc_profile`) pass veraPDF too; against PDF/A-3u the files fail only `pdfaid:conformance` (they say B). Not verified: files made from other invoices or user templates, PDF/A-3u and 3a (not claimed), a received hybrid (XmlCraft does not check one). One defect of the engine is known and affects rule outcomes: it refuses `normalize-space()` and `string-length()` without an argument on a node, which `xmlcraft-schematron` works around by writing them out as `f(string(.))`, their definition. (A second one is fixed: the published `xee` answered `NaN gt x` and `NaN ge x` with true, so a rule comparing `number()` of a missing value could pass; the vendored `xee-interpreter` compares NaN as XPath says, M9.12.) A check the engine cannot compile or evaluate is reported as not evaluated with its reason and is never counted as passed or failed. Not bundled, so not measured: the Peppol BIS Billing 3 rules and the FatturaPA schema (their publishers' terms reserve redistribution, AGENTS.md §1.6).

## XPath profiler and debugger overhead

Measured 2026-11-18 with `cargo test --release -p xmlcraft-query --test profile -- --ignored --nocapture` (the test `overhead`): the fastest of seven runs of `count(//item[price mod 3 = 0][name])` over a generated shop of 20,000 items, on the development machine.

| Run | Time | Engine instructions |
|---|---|---|
| Normal evaluation (`Prepared::evaluate`, no hook) | 84.6 ms | 4,680,121 |
| Profiled (`Prepared::profile`, the hook before every instruction, a clock read each time) | 200.2 ms | 4,680,121 |

A profiled run takes about 2.4 times as long (about 18 ns an instruction normally, 43 ns profiled). A normal evaluation pays one check of an `Option` per instruction for the hook; it was not measured against an engine without the patch (an A/B build), and the test `a_normal_evaluation_is_not_slowed_by_the_hook` only bounds it generously (a normal run is faster than a profiled one). A debugged run has the same cost as a profiled one between its stops.

The XSLT profiler and debugger (M7.22, `query.xslt-profiler` and `query.xslt-debugger`) use the same hook on the transformation, so a normal transformation pays only the same check. Their granularity is the template rule (hits, self and total cost; a stop when a rule is applied, with the node it matched) and the parts of the stylesheet's XPath expressions (as in the XPath profiler and debugger); XSLT instructions and literal result elements are not entries or stops of their own, and the engine (xee-xslt-compiler 0.1.6) has no `xsl:call-template`, named templates or `xsl:variable`. The overhead of a profiled transformation was not measured separately. Tested by `crates/query/tests/xslt_profile.rs` and `xslt_debug.rs`, `crates/automation/tests/xslt_debug.rs` and `crates/ui-egui/tests/xslt_profile_debug.rs`.

The XQuery profiler and debugger (M7.23, in the same entries as XPath's) use the same hook on a compiled query. The profiler lists each declared function (calls, self cost while it is the innermost declared function running, total with recursion counted once; the self counts and what ran outside every function add up to the run), each FLWOR clause (hits: items, tuples, groups or windows, or evaluations) and each part of the query. The debugger stops at the parts of the query, with line breakpoints, a call stack of declared functions with their arguments, the variables in scope (parameters, FLWOR and quantifier variables, each `let` from the end of its expression), the context item and the result so far. Missing beyond XPath's: global variables before their first read, a call graph, per-binding rows of a `for` with a positional variable, step out of a whole function (it leaves the part). The overhead of a profiled query was not measured separately. Tested by `crates/xquery/tests/profile.rs` and `debug.rs`, `crates/automation/tests/xquery.rs` and `xquery_debug.rs`, and `crates/ui-egui/tests/xquery_profile_debug.rs`.

## W3C XQuery and XPath test suite (QT3, XQuery 3.1)

`cargo xtask conformance xquery [--fetch]` downloads the QT3 suite (`github.com/w3c/qt3tests`, W3C software and document licence) at a pinned commit (201a6e46, checked by SHA-256) into `conformance/` (never committed) and runs the test sets of `prod/` and `fn/` through `xmlcraft-xquery`. A test case runs when its dependencies name XQuery 3.1 (`XQ10+`, `XQ30+`, `XQ31+`, `XQ31`) and nothing the engine leaves out (schema awareness, static typing, serialization tests, XML 1.1, the namespace axis, collations, collections, other optional features); an environment with a schema, a collection, parameters, a context item expression, collations or decimal formats is skipped. The assertions are the suite's (`error` by code, `assert-eq`, `assert-deep-eq`, `assert`, `assert-true`/`-false`, `assert-empty`, `assert-count`, `assert-type`, `assert-string-value`, `assert-xml`, `assert-permutation`, `any-of`, `all-of`, `not`); the serialization assertions count as failures.

| Test sets | Passed | Run |
|---|---|---|
| `fn/` | 8,672 (89.28%) | 9,713 |
| `prod/` | 10,219 (93.02%) | 10,986 |
| all | **18,891 (91.27%)** | 20,699 (2,643 skipped) |

The 1,808 that fail are listed in `xtask/baselines/xquery.txt` (a new failure fails the run, a fixed one still listed too). The largest groups: `fn:format-number` and the decimal formats (not supported), `fn:xml-to-json`, `fn:function-lookup` and named references to declared functions, the formatting of dates and integers, namespaces in direct constructors, annotations. What is missing is in [gaps.md](gaps.md) (gap 6).

The XQuery Update Facility 3.0 (M7.24, `query.xquery-update`) is not measured by a W3C suite: QT3 has no update tests (its `XQUpdate` feature marks none at the pinned commit), and the Update Facility's own test suite is not fetched. It is measured by its tests: every static error and dynamic error code, each primitive and the order of application (`crates/xquery/tests/update_static.rs`, `update_eval.rs`), and a property test that generates documents and updates and checks that the minimal edits of the text, read again, give the tree applying the list gives, and change no byte outside the targets (`update_text.rs`; each run of `update` makes the same check before it gives an edit).

## W3C XML conformance (xmlconf, 23 September 2013)

`cargo xtask conformance xmlconf [--fetch]` runs the applicable tests of the suite through the same path the editor uses (encoding detection and decoding, then the parser, the DTD reader and the validator, with the external parts of the DTD read from the suite's files) and compares the failures with `xtask/baselines/xmlconf.txt`. Applicable means XML 1.0 fifth edition, namespace-aware: XML 1.1 tests (266), tests for earlier editions only (312), processor-dependent `error` tests (33) and namespace-unaware tests (9) are skipped. A not-well-formed test passes when a well-formedness error is reported; a valid test when no well-formedness or validity error is reported; an invalid test when the document is well-formed and a validity error is reported. External general entities are not read in content (their content is taken as unknown), and the validity errors are not compared with the test's section, only counted.

| Kind | Passed | Of | Rate |
|---|---:|---:|---:|
| not-wf | 1017 | 1017 | 100% |
| valid | 721 | 721 | 100% |
| invalid | 227 | 227 | 100% |

The baseline is empty. How the 359 not-well-formed tests that needed the DTD closed: the DTD reader (M2.6, 306), the rules that tie references to declarations (M2.8, 51: an entity must be declared where the document has all of its declarations and always when standalone, parsed, not external inside an attribute value, without `<` in one, not recursive, with a replacement text that is well-formed where it is used) and the namespace declarations read as the DTD makes them (M2.9, 2: entities in the value of a declaration, and a type that trims it). The invalid tests are caught by: no DOCTYPE (73), an element that is not declared or not complete or not allowed (about 50), attribute declarations and values (about 50: types, defaults, enumerations, ID and IDREF, ENTITY, required, fixed), the standalone document declaration (14), the nesting of parameter entities in declarations, groups and conditional sections (9), and the validity constraints on the declarations (duplicates, ID and NOTATION rules, undeclared notations; about 20).

## Revision history

- 2026-12-12: M10.13: the xsdtests11 row and section (XSD 1.1 slice 1: 96.79% before, 97.67% after; 963 known failures); after review, both runners read every schema document a test lists: xsdtests 99.09% → 99.16% (349 → 322: 28 fixed, `schA5.i` newly failing on a verdict later made indeterminate), xsdtests11 97.78% (920); `xsd.version-1-1` planned → partial; 23 shipped and 136 partial of 192 counted, 47.1% → 47.4% weighted.
- 2026-12-11: M10.12: Replace in Files (`xmlcraft_platform::replace`, `files_replace`, `edit.replace_in_files`); open documents are searched as they are in the editor; `editor.find-in-files` stays partial (notes and evidence updated, Missing: escapes and case conversion in replacements, a whole-file preview, undo for closed files, leaving single hits out)
- 2026-12-11: M9.21: KoSIT's XRechnung tests are measured (`cargo xtask conformance einvoice`: the testsuite 2026-08-31, 82 of 86 valid; the XRechnung Schematron 2.6.0 unit tests, 952 of 954 named rules reported and 839 of 839 kept quiet), after the predicate fix (vendored patch 11; 70 of 86 before), which also passes 8 QT3 predicate tests (91.23% → 91.27%, 18,891 of 20,699); the headline row, the section paragraph, the notes of `einvoice.xrechnung-ubl`, `einvoice.xrechnung-cii` and `einvoice.en16931`; no feature changes status.
- 2026-12-07: M7.25–M7.27: XQuery library modules across files, a Context for `.xq` documents, completion, hover and Go to Definition in queries; `query.xquery`, `query.xpath-completion` and `editor.hover-info` stay partial with new notes and evidence; QT3 90.69% → 91.23% (module import in scope: the runner gives the test sets' modules to the query; 111 tests pass that did not); one status line.
- 2026-12-07: M7.24: `query.xquery-update` planned → partial (the XQuery Update Facility 3.0: `xquery_update`, Preview changes and Apply in the XQuery tab, the changes as minimal edits of the text); the headline 134 → 135 partial, 46.9% → 47.1% weighted; QT3 90.63% → 90.69% (twelve `prod-Annotation` tests pass: function tests with annotations are read); a paragraph on how the Update Facility is measured.
- 2026-12-07: M3.19 and M3.20: the xsdtests row and section (99.09%: schemas 98.48%, instances 99.43%; 349 known failures, from 682); the notes of `xsd.include-import-redefine`, `xsd.component-constraints`, `xsd.complex-types`, `xsd.read-1-0`, `xsd.upa-check`, `validate.xsd` and `view.entry-helpers`; no status changes (23 shipped and 134 partial of 192 counted, 46.9% weighted).
- 2026-12-06: M10.11: the YAML Test Suite is measured (`cargo xtask conformance yaml`, the data release 2022-01-17: accept 308/308, reject 94/94, json 256/256, stream 23/23, spans 402/402); the headline row and the section; the feature counts do not move.
- 2026-12-06: M10.10: `editor.soft-wrap` planned → shipped (View ▸ Soft Wrap, Alt+Z or ⌃⌥Z on macOS, a saved preference, off by default; with its Missing list); the P0 row brought up to the count of 63; 23 shipped and 134 partial of 192 counted, 12.0% shipped, 46.9% weighted.
- 2026-11-23: no offline mode (owner's decision): the entry for the switch is deleted (Tools ▸ Work Offline, `XMLCRAFT_OFFLINE` and `--offline` removed), its command gone from `catalog.auto-download`; the notes that named the switch reworded; 22 shipped and 131 partial of 191 counted features (63 P0), 45.8% weighted.
- 2026-11-19: the QT3 conformance numbers (XQuery 3.1, 90.63% of the cases in scope) and the headline after `query.xquery` became partial (22 shipped, 131 partial, 45.6% weighted); one status line.
- 2026-10-27: M1.12: documents in the app; 8 shipped, 13 partial (7 shipped and 14 partial once its review had moved the clipboard back to partial).
- 2026-10-27: M1.13: well-formedness on a worker thread, the Messages and Outline panes, F7 and Go to Line. Go to Line went from planned to shipped; the outline, the messages, the well-formedness check and namespace well-formedness went from planned to partial: 8 shipped and 18 partial, from 7 shipped and 14 partial after M1.12 (the clipboard had gone back to partial in its review).
- 2026-10-27: M1.5: first conformance numbers.
- 2026-10-27: created.
- 2026-10-27: M1.11 and M1.14: pretty-print and minify as minimal edits, the document and XML tools (`doc_*`, `xml_wellformed`, `xml_outline`, `xml_format`) and `xmlcraft-cli check` and `format`; 10 shipped and 18 partial.
- 2026-10-27: M1.8: find and replace (bar, options, counter, highlights, `doc_find`/`doc_replace`) and ⌘D multi-cursor: find/replace is partial; 10 shipped and 19 partial.
- 2026-10-27: M1.9a: matching tag highlight and jump (`editor.matching-tags` planned → partial); 10 shipped and 20 partial, 13.2% weighted.
- 2026-10-27: M1.9b: auto-pairing of attribute quotes (`editor.auto-pairing` planned → partial); 10 shipped and 21 partial, 13.5% weighted.
- 2026-10-27: M1.9c: folding (`editor.code-folding` planned → partial); 10 shipped and 22 partial, 13.8% weighted.
- 2026-10-27: M1.10a: auto-close tags, end-tag completion and smart indent (`editor.auto-close-tags` and `editor.auto-indent` planned → partial); 10 shipped and 24 partial, 14.5% weighted.
- 2026-10-27: M1.10b: toggle comment and expand/shrink selection (`editor.comment-toggle` and `editor.expand-selection` planned → partial); 10 shipped and 26 partial, 15.1% weighted.
- 2026-10-27: M1.15: large files (`editor.large-files` planned → partial): colouring far into a very large document starts from an estimate (first jump 1.2 s → 0.23 ms for 100 MB) and `cargo xtask bench` holds the targets; 10 shipped and 27 partial, 15.5% weighted.
- 2026-10-27: M1.10c: tag-rename sync (`editor.tag-rename-sync` planned → partial); 10 shipped and 28 partial, 15.8% weighted.
- 2026-10-27: M1.8: column selection (`editor.column-selection` planned → partial); 10 shipped and 29 partial, 16.1% weighted.
- 2026-10-28: M1.12: recent files (`editor.recent-files` planned → partial); 10 shipped and 30 partial, 16.4% weighted.
- 2026-10-28: M2.1: OASIS XML Catalogs 1.1 resolution (`catalog.oasis-catalogs` planned → partial); 10 shipped and 31 partial, 16.8% weighted.
- 2026-10-28: M2.6: the DTD reader (six `dtd.*` features planned → partial); xmlconf not-well-formed 64.7% → 94.8%; 10 shipped and 37 partial, 18.8% weighted.
- 2026-10-28: M2.8: entity references checked against the declarations (`dtd.general-entities` planned → partial); xmlconf not-well-formed 94.8% → 99.8%; 10 shipped and 38 partial, 19.1% weighted.
- 2026-10-28: M2.7: the DTD compiled to a grammar (`dtd.determinism-warning` planned → partial; the notes of `dtd.content-models`, `dtd.attlist` and `dtd.notations` say what the compile checks); 10 shipped and 39 partial, 19.4% weighted.
- 2026-10-28: M2.9: validation against a DTD (`validate.dtd` and `validate.entity-limits` planned → partial); xmlconf now validating, not-well-formed 99.8% → 100%, valid and invalid 100%; 10 shipped and 41 partial, 20.1% weighted.
- 2026-10-28: M2.10 and M2.13 (first parts): Validate (F8) in the app, the tool `xml_validate` and `xmlcraft-cli validate` (`validate.dtd` gets its commands and tools, `validate.error-positions` planned → partial); 10 shipped and 42 partial, 20.4% weighted.
- 2026-10-28: M3.1: `xmlcraft-pattern` (XSD regular expressions); the note of `xsd.regex-patterns` says what exists; the status stays planned (nothing a user can reach uses it yet).
- 2026-10-28: M2.2 (first part): the bundled schemas, ten W3C files with their catalogs (`catalog.bundled-schemas` planned → partial); 10 shipped and 43 partial of 152 counted, 20.7% weighted, P0 33.6%.
- 2026-10-28: M2.11: Entry Helpers from the DTD and the tool `xml_entry_helpers` (`view.entry-helpers` planned → partial); 10 shipped and 44 partial of 152 counted, 21.1% weighted, P0 34.4%.
- 2026-10-28: M2.3 (first part): `xmlcraft-resolve` (the chain, the cache rules, the policy); notes of `catalog.auto-download`, `catalog.disk-cache`, `catalog.offline-mode`, `catalog.user-catalogs` and `catalog.resolution-trail` say what exists; no status changes (nothing is reachable by a user yet).
- 2026-10-28: M3.2: `xmlcraft-datatypes`; the notes of `xsd.simple-types` and `xsd.date-time-types` say what exists; the statuses stay planned (nothing a user can reach uses it yet).
- 2026-10-28: M3.3: `xmlcraft-xsd::read`; the note of `xsd.read-1-0` says what exists; the status stays planned (no tool or command reaches it yet).
- 2026-10-28: M3.4–M3.9 (first part): the XSD engine (`xmlcraft-xsd` assembles and compiles, `xmlcraft-validate` validates against a schema); notes of `xsd.complex-types`, `xsd.groups`, `xsd.wildcards`, `xsd.substitution-groups`, `xsd.identity-constraints`, `xsd.include-import-redefine`, `xsd.upa-check`, `xsd.component-constraints` and `validate.xsd` say what exists and what is missing; no status changes (nothing a user can reach calls it yet).
- 2026-10-29: M3.15 (first part): validation against an XML Schema from a tool (`validate.xsd` and `validate.schema-association` planned → partial); 10 shipped and 46 partial, 21.7% weighted.
- 2026-10-29: M4.1–M4.4 (headless): schema inference (`generate.schema-xsd`, `generate.schema-dtd`, `generate.schema-options` and `generate.schema-multi-file` planned → partial); 10 shipped and 50 partial, 23.0% weighted.
- 2026-10-29: M3.10: the W3C XML Schema Test Suite is run (`cargo xtask conformance xsdtests`) and ratcheted: 98.23% of its accepted tests (schemas 96.21%, instances 99.34%), above the 90% the plan asks for M3 and the 95% for 0.1.0.
- 2026-10-29: M4.5–M4.6 (headless): sample generation (`generate.sample-xsd`, `generate.sample-dtd`, `generate.sample-options` and `generate.sample-pattern-values` planned → partial); 10 shipped and 54 partial, 24.3% weighted.
- 2026-10-29: M4.8: New from Template and the home view (`project.new-from-template` planned → partial).
- 2026-10-29: M2.10: validating while typing (`validate.on-edit` planned → partial); 10 shipped and 57 partial, 25.3% weighted.
- 2026-10-29: M4.9: the About window and `cargo xtask contributors` (`app.about-credits` planned → partial); 10 shipped and 56 partial, 25.0% weighted.
- 2026-10-29: M3.11 (first part): XSD files are offered what XML Schema allows from the bundled XMLSchema.xsd (`xsd.authoring-completion` planned → partial); 10 shipped and 55 partial, 24.7% weighted.
- 2026-10-29: M4.4 and M4.6 (the dialogs): the `generate.schema-*` and `generate.sample-*` features get their commands (`xml.generate_schema`, `xml.generate_sample`) and UI evidence; still partial (what is missing is in their notes); 10 shipped and 54 partial, 24.3% weighted.
- 2026-10-30: M4.7 (first part): the bundle has 100 W3C files; the note of `catalog.bundled-schemas` says which and what is missing; no status change.
- 2026-10-30: M2.4: the HTTP client and the disk cache; `catalog.disk-cache`, `catalog.auto-download` and `catalog.offline-mode` planned → partial (10 shipped and 61 partial, 26.9% weighted; P0 43.0%).
- 2026-11-05: the headline numbers are measured again with `cargo xtask parity` (154 counted features, 10 shipped, 67 partial).
- 2026-11-05: the headline moved to 71 partial and 29.5% weighted: the three completion features (M1.10d) went from planned to partial (quick fixes, M3.14, did so just before, in the 68 partial).
- 2026-11-05: the scope grew by 43 planned features (M5–M9) and `scope.xbrl` and `scope.web-services` are in scope: 197 counted features, 5.1% shipped, 23.1% weighted; 2026-11-05 (review): eight duplicate entries folded into their neighbours, 188 counted features, 5.3% shipped, 24.2% weighted.
- 2026-11-05: M5.2: `json.editor`, `json.jsonc`, `json.lines` and `json.language-abstraction` planned → partial; 10 shipped and 75 partial of 188 counted features, 25.3% weighted.
- 2026-11-05: M5.4: `json.schema-validate` planned → partial; the JSON Schema Test Suite is measured (4938 of 4950 required tests); 10 shipped and 76 partial of 188 counted features, 25.5% weighted.
- 2026-11-05: M6.3: `project.diff-files`, `project.diff-three-way` and `project.diff-ignore-options` planned → partial (the `xmlcraft-diff` crate and the tools `diff_compare` and `diff_merge`; no window yet); with the YAML (M5.6), BSON (M5.8) and JSON Schema (M5.4) entries that moved before it, 10 shipped and 81 partial of 188 counted features, 26.9% weighted.
- 2026-11-05: M5.9: `json.yaml-validate` planned → partial and `json.schema-validate` gets the window (F8 against the `$schema` a document names); 10 shipped and 82 partial of 188 counted features, 27.1% weighted.
- 2026-11-05: M5.10: the meta-schemas of the five drafts and the OpenAPI 2.0, 3.0, 3.1 and 3.2 schemas are bundled (`json.schema-validate` and the new `json.openapi` evidence); the JSON Schema Test Suite is 4948 of 4950 (99.96%), the ten tests that needed the meta-schemas now pass; `openapi.v2`, `openapi.v30`, `openapi.v31`, `openapi.v32` and `json.openapi` planned → partial; 10 shipped and 87 partial of 188 counted features, 28.5% weighted.
- 2026-11-05: M9.1: `pdf.embedded-xml` planned → partial (`xmlcraft-pdf`, `pdf_files`).
- 2026-11-05: M7.1: `query.xpath-evaluator` planned → partial (`xmlcraft-query`, `xpath_eval`; XPath 3.1 on `xee`); 10 shipped and 82 partial of 188 counted features, 26.3% weighted.
- 2026-11-05: M9.2: `pdf.incremental-update` planned → partial (`Pdf::replace_embedded`, `pdf_replace_file`); 10 shipped and 86 partial of 188 counted features, 28.2% weighted.
- 2026-11-05: M8.3: `soap.wsdl-editor` and `soap.client` planned → partial (`xmlcraft-wsdl`, `wsdl_describe`, `soap_sample`: reading WSDL and making requests, nothing sent yet); 10 shipped and 93 partial of 188 counted features, 30.1% weighted.
- 2026-11-05: M6.5: `view.grid` planned → partial (`xmlcraft-grid`, `grid_rows`, `grid_edit`, View ▸ Grid: the model, its minimal text edits and a window with in-place editing); 10 shipped and 98 partial of 188 counted features, 31.4% weighted.
- 2026-11-05: M7.4: `query.xslt-transform` planned → partial (`xmlcraft_query::transform`, `xslt_transform`: the part of XSLT the published `xee` implements); 10 shipped and 92 partial of 188 counted features, 29.8% weighted.
- 2026-11-05: M8.3: `soap.wsdl-editor` and `soap.client` planned → partial (`xmlcraft-wsdl`, `wsdl_describe`, `soap_sample`: reading WSDL and making requests, nothing sent yet); 10 shipped and 93 partial of 188 counted features, 30.1% weighted.
- 2026-11-05: M8.3: `soap.wsdl-editor` and `soap.client` planned → partial (`xmlcraft-wsdl`, `wsdl_describe`, `soap_sample`: reading WSDL and making requests, nothing sent yet); 10 shipped and 99 partial of 188 counted features, 31.6% weighted.
- 2026-11-05: M7.3: `validate.schematron` planned → partial (`xmlcraft-schematron`, F8 with `xml-model`, `schematron_validate`); 10 shipped and 92 partial of 188 counted features, 29.8% weighted.
- 2026-11-05: M9.4: `einvoice.xrechnung-ubl`, `einvoice.xrechnung-cii`, `einvoice.en16931`, `einvoice.peppol-bis3`, `einvoice.fatturapa` and `einvoice.zugferd-facturx` planned → partial (`xmlcraft-einvoice`, `einvoice_detect`: recognition only); 10 shipped and 92 partial of 188 counted features, 29.8% weighted.

- 2026-11-06: M10.1: `editor.autosave-recovery` planned → shipped (the text of unsaved documents is kept on disk and offered after a crash); 11 shipped and 110 partial of 188 counted features, 35.1% weighted. The twelve copies of the status line that parallel pull requests had left at the top of this document were folded into one.

- 2026-11-06: M9.8: `xbrl.taxonomy` planned → partial (the taxonomy an instance names is read and its facts are checked against its concepts); 11 shipped and 111 partial of 188 counted features, 35.4% weighted.

- 2026-11-06: M10.2: `view.tabs` partial → shipped (tabs share the room, the strip scrolls and tabs are dragged to new places); 12 shipped and 110 partial of 188 counted features, 35.6% weighted.

- 2026-11-06: M5.15: `catalog.schemastore` planned → partial (Assign Schema finds the schemas for a JSON or YAML file in SchemaStore's catalog, fetched when asked); 12 shipped and 111 partial of 188 counted features, 35.9% weighted.

- 2026-11-07: the tab menu (`view.tabs`: close the tab, the others or those to its right, copy its path) and the log file (`app.log-file` shipped); 13 shipped and 114 partial of 189 counted features, 37.0% weighted.

- 2026-11-11: after 0.2.1: `json.completion` (BSON, YAML flow collections, empty shapes), `generate.json-schema` and `generate.sample-json` planned → partial, `validate.xsd-self-check`, `xsd.go-to-definition`, `catalog.xinclude`, `catalog.resolution-trail`, `catalog.schema-browser` and `validate.multiple-files` planned → partial, `editor.completion-document` partial → shipped, `editor.completion-values` stays partial (IDREF/IDREFS added); the parity audit: `dtd.parse`, `dtd.conditional-sections` and `catalog.oasis-catalogs` partial → shipped, `xsd.simple-types`, `xsd.groups`, `xsd.wildcards`, `xsd.regex-patterns` and `xsd.date-time-types` planned → shipped (each with a test through `xml_validate` or F8), the other XSD entries planned → partial; 22 shipped and 125 partial of 189 counted features, 44.7% weighted.
- 2026-11-11: M9.10, M9.11: the e-invoice rules section added (per rule set: assertions, compiled, outcomes on the fixtures); `einvoice.xrechnung-ubl`, `einvoice.xrechnung-cii` and `einvoice.en16931` stay partial with new evidence (`einvoice_validate`), `einvoice.peppol-bis3` and `einvoice.fatturapa` stay partial (not bundled: licence).

- 2026-11-12: M11 (workbench): `view.docking` planned → partial (dock panels around a protected editor, the layout saved with the preferences; floating windows and more tools as panels are missing); 22 shipped and 126 partial of 189 counted, 45.0% weighted.
- 2026-11-12: M9.12–M9.14: NaN comparisons fixed; `einvoice_model`; `pdf.generate-invoice` added as partial (`einvoice_render_pdf`), `einvoice.zugferd-facturx` notes the hybrid writer; 190 counted features.
- 2026-11-12: M11.8–M11.12: the XPath, XSLT, Compare, Merge, Convert, OpenAPI, SOAP and SOAP Debugger windows are tool windows (Query, Compare, Transform, HTTP & OpenAPI, SOAP); no status changed; `query.xpath-evaluator` no longer lacks a docked panel; headline unchanged (22 shipped, 126 partial of 189, 45.0% weighted).
- 2026-11-12: M6.10–M6.12: the Grid view's tables of repeated items for XML, JSON, JSON Lines, YAML and BSON (model, `grid_table`, `grid_table_edit`, the table display); gap 7 narrowed to the graphical schema editor and what the Grid still lacks; `view.grid` stays partial; 22 shipped and 126 partial of 189 counted features, 45.0% weighted.
- 2026-11-13: M13: `einvoice.window` added as partial (the E-Rechnung tool window); F8 runs the e-invoice rules into Problems; the e-invoice, `pdf.generate-invoice` and `view.docking` notes and evidence updated; 22 shipped and 128 partial of 191 counted features, 45.0% weighted.
- 2026-11-18: M9.16, M9.17: the e-invoice PDFs checked with veraPDF 1.30.4 and Mustang 2.26.0 (new section; one PDF/A rule fixed) and the rule outcomes with Saxon-HE 12.9 (114 of 114 rule-set runs on 61 invoices agree after one engine fix); `pdf.generate-invoice`, `einvoice.zugferd-facturx`, `einvoice.en16931`, `einvoice.xrechnung-ubl` and `einvoice.xrechnung-cii` notes and evidence updated, no status changed; the eight stacked status lines folded into one; 22 shipped and 128 partial of 191 counted features, 45.0% weighted.
- 2026-11-18: M7.12–M7.15: the XPath profiler and debugger (`query.xpath-xquery-profiler` and `query.xpath-xquery-debugger` stay partial with new evidence and notes); the overhead of the profiler measured (2.4 times a normal run).
- 2026-11-18: M8.11–M8.13: `view.browser-preview` planned → partial (the Preview tool window, `html_preview`); `html.editing` and `view.docking` notes updated; 22 shipped and 131 partial of 192 counted features, 45.6% weighted.
- 2026-11-18: parity closers (M5.22–M5.25, M7.16, M8.14, M10.8): `json.yaml-editor` (YAML Format), `json.editor` (JSON quick fixes), new `json.go-to-ref`, `json.yaml-validate` and `json.bson-avro` (BSON validation), `openapi.request-builder` and `soap.client` (authentication, history), `query.xslt-transform` (parameters): notes say what is still missing, no status changed; 22 shipped and 129 partial of 192 counted features, 45.1% weighted.
- 2026-11-18: M9.18–M9.20: `xbrl.dimensions` planned → partial (definition linkbases, the XBRL Dimensions 1.0 model and the dimensional validation of facts and contexts, tested on synthetic taxonomies; no conformance suite); the XBRL tool window in `xbrl.instance-validation`; 22 shipped and 131 partial of 192 counted features, 45.6% weighted.
- 2026-11-23: M7.22: `query.xslt-profiler` and `query.xslt-debugger` planned → partial (`xslt_profile`, `xslt_debug_*`, the Profile and Debug modes of the XSLT tab; granularity: template rules and the parts of the stylesheet's expressions); a paragraph on them under the XPath profiler and debugger overhead; 22 shipped and 134 partial of 192 counted features, 46.4% weighted.
- 2026-12-06: M7.23: the XQuery profiler and debugger: `query.xpath-xquery-profiler` and `query.xpath-xquery-debugger` stay partial (XQuery no longer in their Missing; `xquery_profile`, `xquery_debug_*`, the Profile and Debug modes of the XQuery tab); a paragraph on them; the headline is unchanged (22 shipped, 133 partial, 46.3% weighted).
- 2026-12-06: M10.9: `editor.fonts-other-scripts` added as partial (text in 22 other scripts drawn with an installed font; no headless tool, as it is how the window draws text); 22 shipped and 134 partial of 192 counted, 46.4% weighted.
