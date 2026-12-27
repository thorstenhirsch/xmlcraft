<p align="center"><img src="assets/app-icon/xmlcraft.svg" alt="XmlCraft logo: a cyberpunk fox between angle brackets" width="128"></p>

# XmlCraft

An open-source, clean-room editor for XML, JSON and YAML, built to match the feature set of the leading commercial XML editors, written in Rust.

> **Status:** in active development, with releases for all three platforms ([the latest](https://github.com/thorstenhirsch/xmlcraft/releases/latest)). Downloads: macOS (universal `.dmg`), Windows (x64 and arm64, `.msi` or portable `.zip`), Linux (x86_64 and aarch64: AppImage, `.deb`, `.rpm`, `.tar.gz`) and the command line `xmlcraft-cli`; `SHA256SUMS.txt` lists every checksum. The macOS build is ad-hoc signed (macOS asks you to allow it in System Settings ▸ Privacy & Security) and the Windows builds are unsigned (SmartScreen: "More info" ▸ "Run anyway"); you can also build from source. What is done and what is not is kept honestly in [ROADMAP.md](ROADMAP.md), [docs/gaps.md](docs/gaps.md) and [docs/target-app-parity.md](docs/target-app-parity.md).

## What it does today

- **Editing.** XML, JSON (also JSONC, JSON5 and JSON Lines), YAML, DTD, XQuery, XSLT and HTML with syntax colouring, typing aids, folding, multi-cursor and column selection, a split editor, bookmarks, whitespace and indentation guides, find and replace (literal and regular expressions, inside a selection, also across files) and formatting as minimal edits. A document is its text: opening a file and saving it without edits writes the same bytes (encoding, BOM, line endings and all), and it works on documents that are not well-formed. XML documents up to 256 MiB open; above 32 MiB they are validated as they are read, and the command line checks files of any size.
- **Validation** as you type and on F8: DTD, XML Schema 1.0 and 1.1, RELAX NG (XML and compact syntax), JSON Schema (also for YAML and BSON) and Schematron, with quick fixes for common problems. A validity problem leads to the declaration of its rule, and the Info window says what the schema says about the element at the caret. Schema completion, the Entry Helpers and Go to Definition know what the grammar allows at the caret (DTD, XML Schema, RELAX NG, and JSON Schema for JSON and YAML), in documents and in the XSD and DTD files themselves.
- **AI help, checked before it changes anything.** Ask for a fix of validation problems (the result is validated again and shown as a diff before you apply it), an explanation of a problem in your language, a query or a transformation from a description, realistic values for a sample, or the values of an invoice PDF. Use your own key (Anthropic, OpenAI, Gemini, OpenRouter and others, or any OpenAI-compatible server, also one on your machine), or the free Kilo gateway, which needs no account and asks first. Nothing is sent without a click, and "What was sent" shows it.
- **Queries and transformations.** XPath 3.1, XQuery 3.1 with the Update Facility and modules, and XSLT 3.0 (most of the language, not all of it), with completion, a debugger and a profiler. In a transformation, a click in the result leads to the instruction and the source node that wrote it, and back.
- **Schemas as pictures.** Content-model diagrams of an XML Schema (click to go to the declaration, export as SVG) and its documentation as one HTML file.
- **Projects.** Open a folder: a file tree, Validate Project over every file in it, and Find in Schemas for declarations.
- **Views.** A grid that edits repeating elements and arrays as tables, an outline, a browser preview, and Compare: two documents or two folders, and a three-way or tree merge.
- **Schemas and samples.** Generate an XSD, a DTD or a JSON Schema from documents and a sample document from a schema; convert between XML, JSON and YAML; keep your own catalogs.
- **Around XML.** E-invoices (UBL and CII: the EN 16931 and XRechnung rules and a readable view; a new one written from a form or from a PDF; a hybrid PDF made from a template, with your logo and a payment code, or the XML added to your own PDF; a check that a PDF says what its XML says, and of a whole folder of invoices), XBRL and Inline XBRL (facts, labels, presentation, dimensions), SOAP and WSDL, HTTP and OpenAPI, BSON and Avro.
- **Standard schemas ship with the app** (the W3C ones such as XHTML, SVG, MathML, XML Signature, SOAP and WSDL, and the e-invoice sets), found by their public identifier, address or namespace, so an XHTML page or an SVG drawing validates without downloading anything. Any other schema or DTD that a document names and that is not an open document, in your catalogs or a file is **downloaded**, over https where the server has it, and kept on disk for 30 days before the server is asked whether it changed. Only addresses on the internet are asked: never this computer or your own network (`XMLCRAFT_ALLOW_PRIVATE_HOSTS=1` allows an intranet's schema server), and a namespace is a name that is never fetched. Help ▸ Check for Updates asks GitHub for the newest release when you choose it, and only then. There is no telemetry.
- **Headless.** The engine is also a set of tools for scripts and agents: `xmlcraft-cli` (`check`, `validate`, `infer`, `sample`, `format`, `run <tool>`), an opt-in MCP server and an opt-in control channel for the window. `xmlcraft-cli tools` lists the tools.

### Measured against the public test suites

| Suite | Passing |
|---|---|
| W3C XML conformance (xmlconf) | 100% |
| W3C XML Schema, 1.0 and 1.1 | 99.6% and 99.7% |
| RELAX NG (James Clark's tests) | 99% |
| W3C XQuery and XPath (QT3, the cases in scope) | 95% |
| W3C XSLT 3.0 (the cases in scope) | 77% |
| YAML Test Suite | 100% |
| XBRL 2.1 conformance | 81% |

How each is measured, and what fails, is in [docs/target-app-parity.md](docs/target-app-parity.md).

## A look

![The editor: a document, its outline, and Entry Helpers offering what its XML Schema allows at the caret](docs/screenshots/editor.png)

*Entry Helpers offer what the schema allows at the caret: the elements (the required ones marked) and the attributes with the values their types list.*

![Validation: the problems of a document that does not follow its schema, underlined and listed](docs/screenshots/validation.png)

*F8 checks the document against the schema it names; the problems are underlined in the text and listed in Problems (F4 goes to the next).*

![The Generate Schema dialog](docs/screenshots/generate-schema.png)

*Generate an XML Schema (three layouts) or a DTD from the open documents.* The pictures are of the real window, drawn from synthetic documents ([how](docs/screenshots/README.md)).

## Try it

You need a recent stable Rust toolchain.

```sh
cargo run -p xmlcraft -- some.xml        # the desktop app
cargo run -p xmlcraft-cli -- validate some.xml --json
cargo run -p xmlcraft-cli -- tools
```

## Platforms

Windows (x64, arm64), macOS (Intel and Apple Silicon, one universal build) and Linux (x64, arm64). The release pipeline builds all six; see [docs/releasing.md](docs/releasing.md).

## How it is built

XmlCraft follows the conventions of its sibling project [PdfCraft](https://github.com/storytold/pdfcraft): Rust 2024, egui/eframe, a layered workspace checked by `cargo xtask` ([docs/architecture.md](docs/architecture.md)), a never-panic policy (every file, schema and keystroke is untrusted input), and headless automation next to the desktop app. How to work on it is in [docs/development.md](docs/development.md) and [AGENTS.md](AGENTS.md).

```sh
cargo xtask help
```

## Clean-room

XmlCraft is not affiliated with any commercial XML editor vendor. It is built from public specifications (W3C, OASIS, IETF) and black-box behaviour, never from another product's software, files or assets. Product names are the trademarks of their respective owners.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Third-party material and its licences are listed in [NOTICE](NOTICE); the credits are in Help ▸ About.
