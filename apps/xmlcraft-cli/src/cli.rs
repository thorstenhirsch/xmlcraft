//! What `xmlcraft-cli` does: parse the command line, then run it.
//!
//! - `check FILE… [--root DIR] [--json]`: check the files for well-formedness; the problems are printed as `file:line:column: severity: message`.
//! - `validate FILE… [--schema FILE] [--xsd-version auto|1.0|1.1] [--root DIR] [--json]`: check the files for well-formedness and, when they are
//!   well-formed, validity against their DTD, or against the XML Schema they name (`xsi:schemaLocation`) or `--schema` gives, read by the XSD
//!   version `--xsd-version` says (`auto`, the default: 1.1 when the schema's `vc:minVersion` asks for it, else 1.0); the problems are printed as
//!   `file:line:column: severity: message` (a problem in an external text of the DTD, or in a schema document, names that file).
//!   A file larger than 32 MiB is validated as it is read, not held, so it may be larger than the app can open.
//! - `infer FILE… [--dtd] [--layout russian-doll|salami-slice|venetian-blind] [--no-types] [--no-enumerations] [--bounded] [--out DIR [--force]]
//!   [--root DIR]`: generate an XML Schema (or a DTD) from the documents. One file is printed to standard output; with `--out` the files are written
//!   there (a schema with several namespaces is one file each), and a file that exists is only replaced with `--force`.
//! - `sample SCHEMA [--element NAME] [--no-optional] [--repeat N] [--rotate] [--named] [--max-depth N] [--kind xsd|dtd] [--location]
//!   [--out FILE [--force]] [--root DIR]`: generate an XML document that is valid against an XML Schema or a DTD. It is printed, or written
//!   to `--out` (a file that exists is only replaced with `--force`); what could not be made as asked is said on standard error.
//! - `format FILE [--minify] [--indent N | --tabs] [--blank-lines keep|remove] [--check | --in-place] [--root DIR]`: pretty-print (or minify) a
//!   file; the result goes to standard output unless `--in-place`.
//! - `check-one FILE [--edit]`: hold the engine to its promises on one file (what the fuzzer runs): exit 1 and the broken promise on standard
//!   error when one breaks; a file larger than the engine opens is an error too.
//! - `tools [--json]`: the tools and their input schemas.
//! - `run <tool> [key=value …] [--root DIR]`: call one tool. A value is read as JSON when it is (`3`, `true`, `["a"]`), else as text.
//! - `run --script FILE [--root DIR] [--keep-going]`: run a JSON list of steps.
//! - `mcp [--root DIR]`: serve the tools over MCP on standard input and output (opt-in; nothing starts it on its own).
//! - `ui --control FILE <method> [key=value …] [--out FILE.png]`: drive a running app that was started with `--control FILE`.
//!
//! Every command that reads documents downloads the schemas and DTDs they name that are not found anywhere else (and keeps them on disk);
//! `--root` confines files, not that.
//!
//! Results are JSON on standard output; messages for a person go to standard error. The exit code is 0 for success, 1 when a tool or
//! request failed (`check`: a problem was found; `format --check`: the file would change), and 2 for a command line that could not be understood.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use xmlcraft_automation::control::ControlClient;
use xmlcraft_automation::file_access::Confinement;
use xmlcraft_automation::{AiAccess, Automation, Content, Network};
use xmlcraft_platform::ai::AiTransport;

pub const USAGE: &str = "Usage:
  xmlcraft-cli check FILE|DIR... [--root DIR] [--json]
  xmlcraft-cli validate FILE|DIR... [--schema FILE] [--xsd-version auto|1.0|1.1] [--root DIR] [--json]
  xmlcraft-cli infer FILE... [--dtd] [--layout russian-doll|salami-slice|venetian-blind] [--no-types] [--no-enumerations] [--bounded]
                       [--out DIR [--force]] [--root DIR]
  xmlcraft-cli sample SCHEMA [--element NAME] [--no-optional] [--repeat N] [--rotate] [--named] [--max-depth N] [--kind xsd|dtd]
                         [--location] [--out FILE [--force]] [--root DIR]
  xmlcraft-cli format FILE [--minify] [--indent N | --tabs] [--blank-lines keep|remove] [--check | --in-place] [--root DIR]
  xmlcraft-cli tools [--json]
  xmlcraft-cli check-one FILE [--edit] [--as xpath|xquery|xslt|xsd|relaxng]
  xmlcraft-cli run <tool> [key=value ...] [--root DIR] [--allow-ai]
  xmlcraft-cli run --script FILE [--root DIR] [--keep-going] [--allow-ai]
  xmlcraft-cli mcp [--root DIR] [--allow-ai]
  xmlcraft-cli ui --control FILE <method> [key=value ...] [--out FILE.png]
  xmlcraft-cli --version | --help

check-one holds the engine to its promises on one file (the fuzzer runs it); --edit also edits it every way and undoes it all; --as takes the file as an
expression, a query or a stylesheet and runs it on a sample document.
A key=value value is read as JSON when it is valid JSON (3, true, [\"a\"]), and as text otherwise.
--root DIR confines every path a tool reads or writes to DIR.
--allow-ai lets the AI tools send text to an AI provider: the one XMLCRAFT_AI_PROVIDER names, else the first whose key is set
(OPENAI_API_KEY, ANTHROPIC_API_KEY, ...), else the free Kilo gateway, which needs no key and may log what is sent. Without it
nothing is ever sent.
A schema or DTD that a document names and that is not found in the open documents, the catalogs, the schemas that ship with the app or
a file is downloaded and kept on disk.";

#[derive(Debug, PartialEq)]
pub enum Command {
    Version,
    Help,
    Check {
        files: Vec<PathBuf>,
        root: Option<PathBuf>,
        json: bool,
    },
    Validate {
        files: Vec<PathBuf>,
        /// An XML Schema to validate against, instead of the DTD or the schema the documents name.
        schema: Option<PathBuf>,
        /// The version of XML Schema the schema is read by (`auto`, `1.0`, `1.1`); `None` is `auto`.
        xsd_version: Option<String>,
        root: Option<PathBuf>,
        json: bool,
    },
    Infer {
        files: Vec<PathBuf>,
        /// Arguments of the `xml_infer` tool beyond the documents.
        options: Value,
        out: Option<PathBuf>,
        force: bool,
        root: Option<PathBuf>,
    },
    Sample {
        file: PathBuf,
        /// Arguments of the `xml_sample` tool beyond the file.
        options: Value,
        out: Option<PathBuf>,
        force: bool,
        root: Option<PathBuf>,
    },
    Format {
        file: PathBuf,
        /// Arguments of the `xml_format` tool beyond the file.
        options: Value,
        root: Option<PathBuf>,
        mode: FormatMode,
    },
    Tools {
        json: bool,
    },
    CheckOne {
        file: PathBuf,
        edit: bool,
        /// `--as`: the file is an expression, a query, a stylesheet or a schema.
        query: Option<xmlcraft_engine::selfcheck::InputKind>,
    },
    Run {
        tool: String,
        args: Value,
        root: Option<PathBuf>,
        allow_ai: bool,
    },
    Script {
        file: PathBuf,
        root: Option<PathBuf>,
        keep_going: bool,
        allow_ai: bool,
    },
    #[cfg(feature = "mcp")]
    Mcp {
        root: Option<PathBuf>,
        allow_ai: bool,
    },
    Ui {
        control: PathBuf,
        method: String,
        params: Value,
        out: Option<PathBuf>,
    },
}

/// What `format` does with the result.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum FormatMode {
    /// Print it.
    Print,
    /// Say whether the file would change (exit code 1 if it would), and print nothing else.
    Check,
    /// Write it back to the file.
    InPlace,
}

/// One `key=value` argument: the value is JSON when it parses as JSON, otherwise a string.
fn key_value(arg: &str) -> Result<(String, Value), String> {
    let (key, value) = arg.split_once('=').ok_or_else(|| format!("expected key=value, got {arg:?}"))?;
    if key.is_empty() {
        return Err(format!("the key is empty in {arg:?}"));
    }
    Ok((key.to_owned(), serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_owned()))))
}

fn object(pairs: Vec<(String, Value)>) -> Value {
    let mut map = Map::new();
    for (k, v) in pairs {
        map.insert(k, v);
    }
    Value::Object(map)
}

/// The value of an option such as `--root DIR`, taken out of `rest`.
fn take_option(rest: &mut Vec<OsString>, name: &str) -> Result<Option<OsString>, String> {
    let Some(i) = rest.iter().position(|a| a.as_os_str() == OsStr::new(name)) else { return Ok(None) };
    if i + 1 >= rest.len() {
        return Err(format!("{name} needs a value"));
    }
    let value = rest.remove(i + 1);
    rest.remove(i);
    if rest.iter().any(|a| a.as_os_str() == OsStr::new(name)) {
        return Err(format!("{name} given twice"));
    }
    Ok(Some(value))
}

/// An option whose value is a file or a folder: any name the system can hold.
fn take_path(rest: &mut Vec<OsString>, name: &str) -> Result<Option<PathBuf>, String> {
    Ok(take_option(rest, name)?.map(PathBuf::from))
}

/// An option whose value is text: a word, a number, the name of an element.
fn take_text(rest: &mut Vec<OsString>, name: &str) -> Result<Option<String>, String> {
    take_option(rest, name)?.map(|value| text(value, name)).transpose()
}

/// An argument that has to be text. (A command line may hold bytes that are not UTF-8: a file name on Linux can.)
fn text(arg: OsString, what: &str) -> Result<String, String> {
    arg.into_string().map_err(|arg| format!("{what} is not valid UTF-8: {arg:?}"))
}

fn take_flag(rest: &mut Vec<OsString>, name: &str) -> bool {
    let before = rest.len();
    rest.retain(|a| a.as_os_str() != OsStr::new(name));
    rest.len() != before
}

fn is_option(arg: &OsStr) -> bool {
    arg.as_encoded_bytes().starts_with(b"--")
}

fn no_unknown_option(rest: &[OsString]) -> Result<(), String> {
    match rest.iter().find(|a| is_option(a)) {
        Some(flag) => Err(format!("unknown option {}", flag.to_string_lossy())),
        None => Ok(()),
    }
}

fn no_extra(rest: &[OsString]) -> Result<(), String> {
    no_unknown_option(rest.get(..1).unwrap_or_default())?;
    match rest.first() {
        None => Ok(()),
        Some(a) => Err(format!("unexpected argument {a:?}")),
    }
}

/// The one file a command takes, once its options are out of `rest`.
fn one_file(rest: Vec<OsString>, command: &str, what: &str) -> Result<PathBuf, String> {
    let [file] = <[OsString; 1]>::try_from(rest).map_err(|rest| format!("{command} takes one {what}, not {}", rest.len()))?;
    Ok(PathBuf::from(file))
}

fn paths(rest: Vec<OsString>) -> Vec<PathBuf> {
    rest.into_iter().map(PathBuf::from).collect()
}

/// The `key=value` arguments of a tool or a request.
fn pairs(rest: impl Iterator<Item = OsString>) -> Result<Vec<(String, Value)>, String> {
    rest.map(|a| key_value(&text(a, "an argument")?)).collect()
}

pub fn parse(args: &[OsString]) -> Result<Command, String> {
    let Some((first, rest)) = args.split_first() else { return Err("no command given".into()) };
    let mut rest: Vec<OsString> = rest.to_vec();
    match first.to_str().ok_or_else(|| format!("unknown command {first:?}"))? {
        "--version" | "-V" | "version" => Ok(Command::Version),
        "--help" | "-h" | "help" => Ok(Command::Help),
        "tools" => {
            let json = take_flag(&mut rest, "--json");
            no_extra(&rest)?;
            Ok(Command::Tools { json })
        }
        "check-one" => {
            let edit = take_flag(&mut rest, "--edit");
            let query = match take_text(&mut rest, "--as")? {
                Some(name) => Some(xmlcraft_engine::selfcheck::InputKind::from_name(&name).ok_or("--as is xpath, xquery, xslt, xsd or relaxng")?),
                None => None,
            };
            no_unknown_option(&rest)?;
            Ok(Command::CheckOne { file: one_file(rest, "check-one", "file")?, edit, query })
        }
        command @ ("check" | "validate") => {
            let root = take_path(&mut rest, "--root")?;
            // Only `validate` has a schema to give; for `check` the option stays in `rest` and is refused below.
            let schema = if command == "validate" { take_path(&mut rest, "--schema")? } else { None };
            let xsd_version = if command == "validate" { take_text(&mut rest, "--xsd-version")? } else { None };
            if let Some(version) = &xsd_version
                && !matches!(version.as_str(), "auto" | "1.0" | "1.1")
            {
                return Err(format!("--xsd-version is auto, 1.0 or 1.1, not {version:?}"));
            }
            let json = take_flag(&mut rest, "--json");
            no_unknown_option(&rest)?;
            if rest.is_empty() {
                return Err(format!("{command} needs at least one file"));
            }
            let files = paths(rest);
            Ok(if command == "check" { Command::Check { files, root, json } } else { Command::Validate { files, schema, xsd_version, root, json } })
        }
        "infer" => {
            let root = take_path(&mut rest, "--root")?;
            let out = take_path(&mut rest, "--out")?;
            let layout = take_text(&mut rest, "--layout")?;
            let mut options = Map::new();
            let dtd = take_flag(&mut rest, "--dtd");
            if dtd {
                options.insert("output".into(), json!("dtd"));
            }
            if let Some(layout) = layout {
                if dtd {
                    return Err("--layout is for an XML Schema, not a DTD".into());
                }
                if !matches!(layout.as_str(), "russian-doll" | "salami-slice" | "venetian-blind") {
                    return Err(format!("--layout is russian-doll, salami-slice or venetian-blind, not {layout:?}"));
                }
                options.insert("layout".into(), json!(layout));
            }
            if take_flag(&mut rest, "--no-types") {
                options.insert("types".into(), json!(false));
            }
            if take_flag(&mut rest, "--no-enumerations") {
                options.insert("enumerations".into(), json!(false));
            }
            if take_flag(&mut rest, "--bounded") {
                options.insert("unbounded".into(), json!(false));
            }
            let force = take_flag(&mut rest, "--force");
            if force && out.is_none() {
                return Err("--force is for --out".into());
            }
            no_unknown_option(&rest)?;
            if rest.is_empty() {
                return Err("infer needs at least one file".into());
            }
            Ok(Command::Infer { files: paths(rest), options: Value::Object(options), out, force, root })
        }
        "sample" => {
            let root = take_path(&mut rest, "--root")?;
            let out = take_path(&mut rest, "--out")?;
            let mut options = Map::new();
            if let Some(element) = take_text(&mut rest, "--element")? {
                options.insert("root".into(), json!(element));
            }
            if let Some(kind) = take_text(&mut rest, "--kind")? {
                if kind != "xsd" && kind != "dtd" {
                    return Err(format!("--kind is xsd or dtd, not {kind:?}"));
                }
                options.insert("kind".into(), json!(kind));
            }
            for (name, key) in [("--repeat", "repeat"), ("--max-depth", "max_depth")] {
                if let Some(n) = take_text(&mut rest, name)? {
                    let n: u64 = n.parse().map_err(|_| format!("{name} needs a whole number, not {n:?}"))?;
                    options.insert(key.into(), json!(n));
                }
            }
            if take_flag(&mut rest, "--no-optional") {
                options.insert("optional".into(), json!(false));
            }
            if take_flag(&mut rest, "--rotate") {
                options.insert("choice".into(), json!("rotate"));
            }
            if take_flag(&mut rest, "--named") {
                options.insert("fill".into(), json!("named"));
            }
            let location = take_flag(&mut rest, "--location");
            let force = take_flag(&mut rest, "--force");
            if force && out.is_none() {
                return Err("--force is for --out".into());
            }
            no_unknown_option(&rest)?;
            let file = one_file(rest, "sample", "schema")?;
            if location {
                // The name is written into the document, so it has to be text.
                let name = text(file.clone().into_os_string(), "the schema's name")?;
                options.insert("schema_location".into(), json!(name));
            }
            Ok(Command::Sample { file, options: Value::Object(options), out, force, root })
        }
        "format" => {
            let root = take_path(&mut rest, "--root")?;
            let mut options = Map::new();
            if take_flag(&mut rest, "--minify") {
                options.insert("minify".into(), json!(true));
            }
            if take_flag(&mut rest, "--tabs") {
                options.insert("tabs".into(), json!(true));
            }
            if let Some(n) = take_text(&mut rest, "--indent")? {
                let n: u64 = n.parse().map_err(|_| format!("--indent needs a number of spaces, not {n:?}"))?;
                if options.contains_key("tabs") {
                    return Err("--tabs and --indent cannot be combined".into());
                }
                options.insert("indent".into(), json!(n));
            }
            if let Some(b) = take_text(&mut rest, "--blank-lines")? {
                if b != "keep" && b != "remove" {
                    return Err(format!("--blank-lines is keep or remove, not {b:?}"));
                }
                options.insert("blank_lines".into(), json!(b));
            }
            let (check, in_place) = (take_flag(&mut rest, "--check"), take_flag(&mut rest, "--in-place"));
            if check && in_place {
                return Err("--check and --in-place cannot be combined".into());
            }
            no_unknown_option(&rest)?;
            let file = one_file(rest, "format", "file")?;
            let mode = if check {
                FormatMode::Check
            } else if in_place {
                FormatMode::InPlace
            } else {
                FormatMode::Print
            };
            Ok(Command::Format { file, options: Value::Object(options), root, mode })
        }
        "run" => {
            let root = take_path(&mut rest, "--root")?;
            let allow_ai = take_flag(&mut rest, "--allow-ai");
            if let Some(file) = take_path(&mut rest, "--script")? {
                let keep_going = take_flag(&mut rest, "--keep-going");
                no_extra(&rest)?;
                return Ok(Command::Script { file, root, keep_going, allow_ai });
            }
            if take_flag(&mut rest, "--keep-going") {
                return Err("--keep-going only applies to --script".into());
            }
            let mut rest = rest.into_iter();
            let tool = rest.next().filter(|t| !is_option(t)).ok_or("run needs a tool name (xmlcraft-cli tools lists them) or --script FILE")?;
            let tool = text(tool, "the tool name")?;
            Ok(Command::Run { tool, args: object(pairs(rest)?), root, allow_ai })
        }
        #[cfg(feature = "mcp")]
        "mcp" => {
            let root = take_path(&mut rest, "--root")?;
            let allow_ai = take_flag(&mut rest, "--allow-ai");
            no_extra(&rest)?;
            Ok(Command::Mcp { root, allow_ai })
        }
        "ui" => {
            let control = take_path(&mut rest, "--control")?.ok_or("ui needs --control FILE (the file the app was started with)")?;
            let out = take_path(&mut rest, "--out")?;
            let mut rest = rest.into_iter();
            let method = rest.next().filter(|m| !is_option(m)).ok_or("ui needs a method such as state, inspect, click or screenshot")?;
            let method = text(method, "the method")?;
            let method = if method.starts_with("ui.") { method } else { format!("ui.{method}") };
            Ok(Command::Ui { control, method, params: object(pairs(rest)?), out })
        }
        other => Err(format!("unknown command {other:?}")),
    }
}

fn say(out: &mut impl Write, text: &str) {
    // A closed pipe (`xmlcraft-cli tools | head`) must end the run quietly, not panic.
    let _ = writeln!(out, "{text}");
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

/// Run a command; returns the exit code.
pub fn execute(command: Command, out: &mut impl Write, err: &mut impl Write) -> u8 {
    match command {
        Command::Version => {
            say(out, &format!("xmlcraft-cli {}", env!("CARGO_PKG_VERSION")));
            0
        }
        Command::Help => {
            say(out, USAGE);
            0
        }
        Command::Tools { json } => {
            if json {
                let list: Vec<Value> = xmlcraft_automation::tools()
                    .iter()
                    .map(|t| json!({ "name": t.name, "title": t.title, "description": t.description, "input_schema": t.input_schema, "read_only": t.read_only, "destructive": t.destructive }))
                    .collect();
                say(out, &pretty(&Value::Array(list)));
            } else {
                for t in xmlcraft_automation::tools() {
                    say(out, &format!("{:<16} {}", t.name, t.title));
                }
            }
            0
        }
        Command::CheckOne { file, edit, query } => {
            // The size first: the file is not read into memory only to be refused.
            let max = xmlcraft_engine::MAX_OPEN_BYTES;
            match std::fs::metadata(&file) {
                Err(e) => return fail(err, &format!("{}: {e}", file.display())),
                Ok(meta) if meta.len() > max as u64 => {
                    return fail(err, &format!("{}: {} bytes are more than the {max} bytes XmlCraft opens", file.display(), meta.len()));
                }
                Ok(_) => {}
            }
            match std::fs::read(&file) {
                Err(e) => fail(err, &format!("{}: {e}", file.display())),
                Ok(bytes) => match query
                    .map_or_else(|| xmlcraft_engine::selfcheck::check(&bytes, edit), |kind| xmlcraft_engine::selfcheck::check_as(kind, &bytes))
                {
                    Ok(()) => 0,
                    Err(why) => fail(err, &format!("self-check failed: {why}")),
                },
            }
        }
        Command::Check { files, root, json } => check("xml_wellformed", &files, None, None, root, json, out, err),
        Command::Validate { files, schema, xsd_version, root, json } => {
            check("xml_validate", &files, schema.as_deref(), xsd_version.as_deref(), root, json, out, err)
        }
        Command::Sample { file, options, out: target, force, root } => sample(&file, options, target.as_deref(), force, root, out, err),
        Command::Infer { files, options, out: dir, force, root } => infer(&files, options, dir.as_deref(), force, root, out, err),
        Command::Format { file, options, root, mode } => format_file(&file, options, root, mode, out, err),
        Command::Run { tool, args, root, allow_ai } => {
            let mut automation = match with_ai(automation(root), allow_ai, err) {
                Ok(a) => a,
                Err(e) => return fail(err, &e),
            };
            match automation.call(&tool, &args) {
                Ok(content) => {
                    for Content::Json(v) in content {
                        say(out, &pretty(&v));
                    }
                    0
                }
                Err(e) => fail(err, &e.to_string()),
            }
        }
        Command::Script { file, root, keep_going, allow_ai } => {
            let text = match std::fs::read_to_string(&file) {
                Ok(t) => t,
                Err(e) => return fail(err, &format!("{}: {e}", file.display())),
            };
            let script: Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => return fail(err, &format!("{} is not JSON: {e}", file.display())),
            };
            let mut automation = match with_ai(automation(root), allow_ai, err) {
                Ok(a) => a,
                Err(e) => return fail(err, &e),
            };
            match xmlcraft_automation::run_script(&mut automation, &script, keep_going) {
                Ok(results) => {
                    say(out, &pretty(&Value::Array(results.iter().map(xmlcraft_automation::StepResult::to_json).collect())));
                    u8::from(results.iter().any(|r| r.outcome.is_err()))
                }
                Err(e) => fail(err, &e),
            }
        }
        #[cfg(feature = "mcp")]
        Command::Mcp { root, allow_ai } => {
            let automation = match with_ai(automation(root), allow_ai, err) {
                Ok(a) => a,
                Err(e) => return fail(err, &e),
            };
            let stdin = std::io::stdin();
            let mut server = xmlcraft_automation::mcp::McpServer::new(automation);
            match server.serve(stdin.lock(), std::io::stdout().lock()) {
                Ok(()) => 0,
                Err(e) => fail(err, &format!("the MCP server stopped: {e}")),
            }
        }
        Command::Ui { control, method, params, out: png } => {
            let mut client = match ControlClient::connect(&control) {
                Ok(c) => c,
                Err(e) => return fail(err, &e),
            };
            match client.call(&method, params) {
                Ok(mut reply) => {
                    // A screenshot is a picture: write the PNG where asked rather than print a wall of base64.
                    if let Some(b64) = reply.get("png_base64").and_then(Value::as_str).map(str::to_owned) {
                        let Some(path) = png else { return fail(err, "this reply is a picture: pass --out FILE.png to save it") };
                        use base64::Engine as _;
                        let bytes = match base64::engine::general_purpose::STANDARD.decode(b64) {
                            Ok(b) => b,
                            Err(e) => return fail(err, &format!("the picture is not valid base64: {e}")),
                        };
                        if let Err(e) = std::fs::write(&path, bytes) {
                            return fail(err, &format!("{}: {e}", path.display()));
                        }
                        if let Value::Object(map) = &mut reply {
                            map.remove("png_base64");
                            map.insert("saved".into(), json!(path.display().to_string()));
                        }
                    }
                    say(out, &pretty(&reply));
                    0
                }
                Err(e) => fail(err, &e),
            }
        }
    }
}

fn value_of(content: Vec<Content>) -> Value {
    match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    }
}

/// A file named on the command line, as the tools want it: their arguments are JSON, which holds text only.
fn tool_name_of(file: &Path) -> Result<&str, String> {
    file.to_str().ok_or_else(|| format!("{}: the file name is not valid UTF-8, which the tools need; rename the file", file.display()))
}

/// A schema given on the command line, as the tool wants it: the tool takes a relative schema from the folder of the document, but a
/// path typed after `--schema` is read like the files are, from the root when there is one and otherwise from the current folder.
fn schema_path(schema: &Path, root: Option<&PathBuf>) -> Result<String, String> {
    let joined = match root {
        Some(root) if schema.is_relative() => root.join(schema),
        _ => schema.to_path_buf(),
    };
    let absolute = std::path::absolute(&joined).map_err(|e| format!("--schema {}: {e}", schema.display()))?;
    absolute.to_str().map(str::to_owned).ok_or_else(|| format!("--schema {}: the path is not valid UTF-8", schema.display()))
}

/// The most files one folder on the command line contributes.
const MAX_FOLDER_FILES: usize = 1000;

/// Whether a file name ends in an extension whose documents are XML (or a RELAX NG schema in the compact syntax, which is checked as
/// a schema): what a folder on the command line contributes. (The engine reads
/// every name it does not know as XML, so its rule cannot pick the XML files of a folder: this list is the narrower one.)
fn is_xml_file(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        matches!(extension.to_ascii_lowercase().as_str(), "xml" | "xsd" | "xsl" | "xslt" | "svg" | "xhtml" | "rng" | "rnc" | "sch" | "wsdl" | "dita")
    })
}

/// The files to check: the arguments as given, with every folder replaced by the XML files under it (at most [`MAX_FOLDER_FILES`]), in the
/// folder's tree order. Each argument is resolved through the root confinement before anything is walked, so a folder outside the root
/// is never listed: it is passed on as it was typed, and the tool refuses it. Files under the root are named relative to it.
fn expand_folders(files: &[PathBuf], root: Option<&Path>, err: &mut impl Write) -> Result<Vec<PathBuf>, String> {
    let confinement = match root {
        Some(root) => Confinement::new(root).map_err(|e| e.to_string())?,
        None => Confinement::none(),
    };
    let mut out = Vec::new();
    for file in files {
        let folder = file.to_str().and_then(|name| confinement.resolve_read(name).ok()).filter(|path| path.is_dir());
        let Some(folder) = folder else {
            out.push(file.clone());
            continue;
        };
        let walked = xmlcraft_platform::walk::files(&folder, &|name| is_xml_file(name), MAX_FOLDER_FILES);
        if walked.truncated {
            let _ = writeln!(err, "xmlcraft-cli: {}: more than {MAX_FOLDER_FILES} files; the rest are not checked", file.display());
        }
        if walked.unreadable > 0 {
            let _ = writeln!(err, "xmlcraft-cli: {}: {} folder(s) could not be read", file.display(), walked.unreadable);
        }
        for path in walked.files {
            match confinement.root() {
                // (The walker follows no links, so a file under a folder inside the root is inside it; a file that is not is left out.)
                Some(root) => {
                    if let Ok(relative) = path.strip_prefix(root) {
                        out.push(relative.to_path_buf());
                    }
                }
                None => out.push(path),
            }
        }
    }
    if out.is_empty() {
        return Err("the folders on the command line hold no XML files".to_owned());
    }
    Ok(out)
}

/// `check` and `validate`: every file through `xml_wellformed` or `xml_validate`. A folder is checked file by file. Exit 1 if any file has an error or cannot be read, or, for
/// `validate`, has no schema or DTD to be valid against, or a schema with errors.
#[allow(clippy::too_many_arguments)]
fn check(
    tool: &str,
    files: &[PathBuf],
    schema: Option<&Path>,
    xsd_version: Option<&str>,
    root: Option<PathBuf>,
    as_json: bool,
    out: &mut impl Write,
    err: &mut impl Write,
) -> u8 {
    let schema = match schema.map(|s| schema_path(s, root.as_ref())).transpose() {
        Ok(schema) => schema,
        Err(e) => return fail(err, &e),
    };
    let files = match expand_folders(files, root.as_deref(), err) {
        Ok(files) => files,
        Err(e) => return fail(err, &e),
    };
    let mut automation = match automation(root) {
        Ok(a) => a,
        Err(e) => return fail(err, &e),
    };
    let (mut code, mut results) = (0u8, Vec::new());
    for path in &files {
        let file = match tool_name_of(path) {
            Ok(file) => file,
            // The other files are still checked.
            Err(why) => {
                code = 1;
                if as_json {
                    results.push(json!({ "file": path.to_string_lossy(), "error": why }));
                } else {
                    let _ = writeln!(err, "xmlcraft-cli: {why}");
                }
                continue;
            }
        };
        let mut arguments = json!({ "path": file });
        if let (Some(schema), Some(map)) = (&schema, arguments.as_object_mut()) {
            map.insert("schema".into(), json!(schema));
        }
        if let (Some(version), Some(map)) = (xsd_version, arguments.as_object_mut()) {
            map.insert("xsd_version".into(), json!(version));
        }
        match automation.call(tool, &arguments) {
            Ok(content) => {
                let result = value_of(content);
                // A schema that has errors makes the verdict doubtful, and a document with no schema was not validated at all.
                let doubtful = result["schema_errors"].as_u64().unwrap_or(0) > 0 || result["note"].is_string();
                if result["errors"].as_u64().unwrap_or(0) > 0 || doubtful {
                    code = 1;
                }
                if let (false, Some(note)) = (as_json, result["note"].as_str()) {
                    let _ = writeln!(err, "xmlcraft-cli: {file}: {note}");
                }
                // Bytes that are not valid in the file's encoding were read as U+FFFD: what was checked is not quite the file.
                if result["lossy"] == true {
                    code = 1;
                    if !as_json {
                        let _ =
                            writeln!(err, "xmlcraft-cli: {file}: has bytes that are not valid in its encoding (checked with each shown as U+FFFD)");
                    }
                }
                if !as_json {
                    for p in result["problems"].as_array().into_iter().flatten() {
                        // A problem in an external text of the DTD is in that file.
                        let place = p["file"].as_str().unwrap_or(file);
                        say(
                            out,
                            &format!(
                                "{place}:{}:{}: {}: {}",
                                p["line"].as_u64().unwrap_or(0),
                                p["column"].as_u64().unwrap_or(0),
                                p["severity"].as_str().unwrap_or("error"),
                                p["message"].as_str().unwrap_or_default()
                            ),
                        );
                    }
                    if result["truncated"] == true {
                        let listed = result["problems"].as_array().map_or(0, Vec::len);
                        let errors = result["errors"].as_u64().unwrap_or(0);
                        let _ = writeln!(err, "xmlcraft-cli: {file}: {errors} errors; only the first {listed} problems are listed");
                    }
                    if result["well_formed"] == true && result["warnings"].as_u64() == Some(0) && result["errors"].as_u64() == Some(0) && !doubtful {
                        // ("Well-formed" is XML's word; a JSON, YAML or DTD file has no syntax errors.)
                        let xml = result["language"].as_str().is_none_or(|l| l == "xml");
                        let verdict = if tool == "xml_validate" {
                            "valid"
                        } else if xml {
                            "well-formed"
                        } else {
                            "no syntax errors"
                        };
                        say(out, &format!("{file}: {verdict}"));
                    }
                }
                results.push(json!({ "file": file, "result": result }));
            }
            Err(e) => {
                code = 1;
                if as_json {
                    results.push(json!({ "file": file, "error": e.to_string() }));
                } else {
                    let _ = writeln!(err, "xmlcraft-cli: {file}: {e}");
                }
            }
        }
    }
    if as_json {
        say(out, &pretty(&Value::Array(results)));
    }
    code
}

/// `infer`: the documents through `xml_infer`; the schema is printed (one file) or written into `dir` (without replacing a file that is
/// there, unless `force`). With a root, the files are written only inside it.
fn infer(
    files: &[PathBuf],
    options: Value,
    dir: Option<&Path>,
    force: bool,
    root: Option<PathBuf>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> u8 {
    let confinement = match &root {
        Some(root) => match xmlcraft_automation::file_access::Confinement::new(root) {
            Ok(c) => c,
            Err(e) => return fail(err, &e.to_string()),
        },
        None => xmlcraft_automation::file_access::Confinement::none(),
    };
    let mut automation = match automation(root) {
        Ok(a) => a,
        Err(e) => return fail(err, &e),
    };
    let sources = match files.iter().map(|f| tool_name_of(f).map(|name| json!({ "path": name }))).collect::<Result<Vec<_>, _>>() {
        Ok(sources) => sources,
        Err(e) => return fail(err, &e),
    };
    let mut args = options;
    if let Value::Object(map) = &mut args {
        map.insert("sources".into(), Value::Array(sources));
    }
    let result = match automation.call("xml_infer", &args) {
        Ok(content) => value_of(content),
        Err(e) => return fail(err, &e.to_string()),
    };
    if result["lossy"] == true {
        let _ = writeln!(err, "xmlcraft-cli: a document has bytes that are not valid in its encoding (read with each shown as U+FFFD)");
    }
    let generated: Vec<(&str, &str)> = result["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| (f["name"].as_str().unwrap_or_default(), f["text"].as_str().unwrap_or_default()))
        .collect();
    let Some(dir) = dir else {
        return match generated.as_slice() {
            [(_, text)] => {
                let _ = write!(out, "{text}");
                0
            }
            many => {
                let names: Vec<&str> = many.iter().map(|(name, _)| *name).collect();
                fail(err, &format!("the schema is {} files ({}): give --out DIR to write them", many.len(), names.join(", ")))
            }
        };
    };
    for (name, text) in generated {
        // The names are made here, but a path is never built from a name that could climb out.
        if name.is_empty() || name.contains(['/', '\\']) || name == ".." {
            return fail(err, &format!("{name:?} is not a file name"));
        }
        match write_file(&confinement, &dir.join(name), text, force) {
            Ok(path) => say(out, &path.display().to_string()),
            Err(message) => return fail(err, &message),
        }
    }
    0
}

/// Write `text` to `wanted` (inside the root, when there is one), making the folders it needs. A file that is there is not replaced,
/// unless `force`. Returns the path written.
fn write_file(confinement: &xmlcraft_automation::file_access::Confinement, wanted: &Path, text: &str, force: bool) -> Result<PathBuf, String> {
    let Some(wanted) = wanted.to_str() else { return Err("the output path is not valid UTF-8".into()) };
    let path = confinement.resolve_write(wanted).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let written = if force {
        std::fs::write(&path, text)
    } else {
        std::fs::OpenOptions::new().write(true).create_new(true).open(&path).and_then(|mut file| file.write_all(text.as_bytes()))
    };
    match written {
        Ok(()) => Ok(path),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!("{} exists (--force replaces it)", path.display())),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// `sample`: the schema through `xml_sample`; the document is printed, or written to `target` (without replacing a file that is there,
/// unless `force`). What could not be made as asked is said on standard error.
fn sample(file: &Path, options: Value, target: Option<&Path>, force: bool, root: Option<PathBuf>, out: &mut impl Write, err: &mut impl Write) -> u8 {
    let file = match tool_name_of(file) {
        Ok(file) => file,
        Err(e) => return fail(err, &e),
    };
    let confinement = match &root {
        Some(root) => match xmlcraft_automation::file_access::Confinement::new(root) {
            Ok(c) => c,
            Err(e) => return fail(err, &e.to_string()),
        },
        None => xmlcraft_automation::file_access::Confinement::none(),
    };
    let mut automation = match automation(root) {
        Ok(a) => a,
        Err(e) => return fail(err, &e),
    };
    let mut args = options;
    if let Value::Object(map) = &mut args {
        map.insert("path".into(), json!(file));
    }
    let result = match automation.call("xml_sample", &args) {
        Ok(content) => value_of(content),
        Err(e) => return fail(err, &e.to_string()),
    };
    for warning in result["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let _ = writeln!(err, "xmlcraft-cli: warning: {warning}");
    }
    let text = result["text"].as_str().unwrap_or_default();
    match target {
        None => {
            let _ = write!(out, "{text}");
            0
        }
        Some(path) => match write_file(&confinement, path, text, force) {
            Ok(written) => {
                say(out, &written.display().to_string());
                0
            }
            Err(message) => fail(err, &message),
        },
    }
}

/// `format`: the file through `xml_format`; the result is printed, checked against the file, or written back (atomically, through the
/// document tools, so a file that changed meanwhile is not replaced).
fn format_file(file: &Path, options: Value, root: Option<PathBuf>, mode: FormatMode, out: &mut impl Write, err: &mut impl Write) -> u8 {
    let file = match tool_name_of(file) {
        Ok(file) => file,
        Err(e) => return fail(err, &e),
    };
    let mut automation = match automation(root) {
        Ok(a) => a,
        Err(e) => return fail(err, &e),
    };
    let mut args = options;
    if let Value::Object(map) = &mut args {
        map.insert("path".into(), json!(file));
    }
    if mode == FormatMode::InPlace {
        // Through a document, so that the file keeps its encoding, byte-order mark and line endings.
        let id = match automation.call("doc_open", &json!({ "path": file })) {
            Ok(content) => value_of(content)["id"].as_u64().unwrap_or(0),
            Err(e) => return fail(err, &e.to_string()),
        };
        if let Value::Object(map) = &mut args {
            map.remove("path");
            map.insert("id".into(), json!(id));
        }
        let changed = match automation.call("xml_format", &args) {
            Ok(content) => value_of(content)["changed"] == true,
            Err(e) => return fail(err, &e.to_string()),
        };
        if changed && let Err(e) = automation.call("doc_save", &json!({ "id": id })) {
            return fail(err, &e.to_string());
        }
        return 0;
    }
    let result = match automation.call("xml_format", &args) {
        Ok(content) => value_of(content),
        Err(e) => return fail(err, &e.to_string()),
    };
    match mode {
        FormatMode::Check => {
            if result["changed"] == true {
                let _ = writeln!(err, "xmlcraft-cli: {file} would be reformatted");
                1
            } else {
                0
            }
        }
        _ => {
            // Not text that would be written over the file's bytes with U+FFFD in them.
            if result["lossy"] == true {
                return fail(err, &format!("{file} has bytes that are not valid in its encoding; nothing was printed"));
            }
            // Print exactly the formatted text (no extra line break), as a person redirecting it to a file expects.
            let _ = write!(out, "{}", result["text"].as_str().unwrap_or_default());
            0
        }
    }
}

fn automation(root: Option<PathBuf>) -> Result<Automation, String> {
    let automation = match root {
        Some(root) => Automation::with_root(&root).map_err(|e| e.to_string())?,
        None => Automation::new(),
    };
    Ok(automation.with_network(network()))
}

/// The session, allowed to ask AI providers when the person said `--allow-ai`. Their text goes to the free gateway when no key is
/// set, so they are told.
fn with_ai(session: Result<Automation, String>, allow_ai: bool, err: &mut dyn Write) -> Result<Automation, String> {
    let session = session?;
    if !allow_ai {
        return Ok(session);
    }
    let session = session.with_ai(AiAccess {
        transport: Box::new(AiTransport::new(concat!("xmlcraft-cli/", env!("CARGO_PKG_VERSION")))),
        environment: Box::new(|name| std::env::var(name).ok()),
    });
    if let Some(warning) = session.ai_warning() {
        let _ = writeln!(err, "xmlcraft-cli: warning: {warning}");
    }
    Ok(session)
}

/// What the tools download with: the web through the cache on disk. (A test never goes to the web.)
fn network() -> Network {
    if cfg!(test) {
        return Network::none();
    }
    Network::standard()
}

fn fail(err: &mut impl Write, message: &str) -> u8 {
    let _ = writeln!(err, "xmlcraft-cli: {message}");
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<OsString> {
        s.split_whitespace().map(OsString::from).collect()
    }

    fn run(command: Command) -> (u8, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = execute(command, &mut out, &mut err);
        (code, String::from_utf8(out).expect("utf-8"), String::from_utf8(err).expect("utf-8"))
    }

    #[test]
    fn simple_commands_parse() {
        assert_eq!(parse(&args("--version")), Ok(Command::Version));
        assert_eq!(parse(&args("-h")), Ok(Command::Help));
        assert_eq!(parse(&args("tools")), Ok(Command::Tools { json: false }));
        assert_eq!(parse(&args("tools --json")), Ok(Command::Tools { json: true }));
    }

    #[test]
    fn run_reads_json_values_and_falls_back_to_text() {
        let c = parse(&args("run command_list menu=View n=3 flag=true list=[1,2] text=a=b --root /tmp")).expect("parses");
        assert_eq!(
            c,
            Command::Run {
                tool: "command_list".into(),
                args: json!({"menu": "View", "n": 3, "flag": true, "list": [1, 2], "text": "a=b"}),
                root: Some(PathBuf::from("/tmp")),
                allow_ai: false
            }
        );
    }

    #[test]
    fn check_one_reads_a_file_and_says_nothing_when_all_is_well() {
        assert_eq!(parse(&args("check-one a.xml --edit")), Ok(Command::CheckOne { file: "a.xml".into(), edit: true, query: None }));
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("a.xml");
        std::fs::write(&path, "<a><b>x</b></a>").expect("writes");
        assert_eq!(run(Command::CheckOne { file: path.clone(), edit: true, query: None }), (0, String::new(), String::new()));
        let (code, _, err) = run(Command::CheckOne { file: dir.path().join("missing.xml"), edit: false, query: None });
        assert_eq!(code, 1);
        assert!(err.contains("missing.xml"), "{err}");
        // A file larger than the engine opens is refused by its size, without being read (a sparse file costs nothing here).
        let big = dir.path().join("big.xml");
        let file = std::fs::File::create(&big).expect("creates");
        file.set_len(xmlcraft_engine::MAX_OPEN_BYTES as u64 + 1).expect("sets the length");
        let (code, _, err) = run(Command::CheckOne { file: big, edit: false, query: None });
        assert_eq!(code, 1);
        assert!(err.contains("more than the"), "{err}");
    }

    #[test]
    fn script_options_parse() {
        assert_eq!(
            parse(&args("run --script s.json --keep-going --root r")),
            Ok(Command::Script { file: "s.json".into(), root: Some("r".into()), keep_going: true, allow_ai: false })
        );
    }

    #[test]
    fn ui_adds_the_ui_prefix_and_keeps_it_when_given() {
        let want = |m: &str| Command::Ui { control: "c.json".into(), method: m.into(), params: json!({"label": "Menu"}), out: None };
        assert_eq!(parse(&args("ui --control c.json click label=Menu")), Ok(want("ui.click")));
        assert_eq!(parse(&args("ui --control c.json ui.click label=Menu")), Ok(want("ui.click")));
    }

    #[test]
    fn mistakes_are_explained() {
        for (line, needle) in [
            ("", "no command given"),
            ("frobnicate", "unknown command"),
            ("tools extra", "unexpected argument"),
            ("tools --what", "unknown option --what"),
            ("run", "run needs a tool name"),
            ("run --root", "--root needs a value"),
            ("run --root a --root b app_info", "given twice"),
            ("run app_info novalue", "expected key=value"),
            ("run app_info =x", "the key is empty"),
            ("run app_info --keep-going", "--keep-going only applies"),
            ("run --script", "--script needs a value"),
            ("ui click", "ui needs --control"),
            ("ui --control c.json", "ui needs a method"),
            ("mcp --root", "--root needs a value"),
            ("mcp extra", "unexpected argument"),
            ("check-one", "check-one takes one file, not 0"),
            ("check-one a.xml b.xml", "check-one takes one file, not 2"),
            ("check-one --what a.xml", "unknown option --what"),
            ("check", "needs at least one file"),
            ("check --what a.xml", "unknown option --what"),
            ("format", "format takes one file, not 0"),
            ("format a.xml b.xml", "format takes one file, not 2"),
            ("format a.xml --indent x", "--indent needs a number"),
            ("format a.xml --blank-lines some", "keep or remove"),
            ("format a.xml --check --in-place", "cannot be combined"),
            ("format a.xml --tabs --indent 4", "--tabs and --indent cannot be combined"),
            ("format a.xml --nope", "unknown option --nope"),
        ] {
            let err = parse(&args(line)).expect_err(line);
            assert!(err.contains(needle), "{line:?}: {err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn arguments_that_are_not_utf_8_are_paths_or_are_explained() {
        use std::os::unix::ffi::OsStringExt as _;
        let odd = OsString::from_vec(b"bad-\xff".to_vec());
        let line = |words: &[&str]| words.iter().map(|w| if *w == "?" { odd.clone() } else { OsString::from(w) }).collect::<Vec<_>>();
        // A file stays a file, whatever its name.
        assert_eq!(parse(&line(&["check-one", "?"])), Ok(Command::CheckOne { file: (&odd).into(), edit: false, query: None }));
        assert_eq!(
            parse(&line(&["check", "?", "--root", "?"])),
            Ok(Command::Check { files: vec![(&odd).into()], root: Some((&odd).into()), json: false })
        );
        assert_eq!(
            parse(&line(&["run", "--script", "?"])),
            Ok(Command::Script { file: (&odd).into(), root: None, keep_going: false, allow_ai: false })
        );
        // What has to be text says so.
        for words in [
            &["?"][..],
            &["validate", "a.xml", "--xsd-version", "?"],
            &["infer", "a.xml", "--layout", "?"],
            &["sample", "s.xsd", "--element", "?"],
            &["sample", "s.xsd", "--kind", "?"],
            &["sample", "s.xsd", "--repeat", "?"],
            &["sample", "?", "--location"],
            &["format", "a.xml", "--indent", "?"],
            &["format", "a.xml", "--blank-lines", "?"],
            &["run", "?"],
            &["run", "app_info", "?"],
            &["ui", "--control", "c.json", "?"],
            &["ui", "--control", "c.json", "click", "?"],
        ] {
            let why = parse(&line(words)).expect_err("refused");
            assert!(why.contains("UTF-8") || why.contains("unknown command"), "{words:?}: {why}");
        }
        // A stray one is an unexpected argument like any other.
        assert!(parse(&line(&["tools", "?"])).expect_err("stray").contains("unexpected argument"));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_name_the_tools_cannot_take_is_reported_and_the_others_are_still_checked() {
        use std::os::unix::ffi::OsStringExt as _;
        let dir = tempfile::tempdir().expect("temp dir");
        let good = dir.path().join("good.xml");
        std::fs::write(&good, "<a/>").expect("writes");
        // (The file is not there: not every file system can hold such a name, and it is refused before it is looked for.)
        let odd = dir.path().join(OsString::from_vec(b"bad-\xff.xml".to_vec()));
        let (code, out, err) = run(Command::Check { files: vec![odd.clone(), good], root: None, json: false });
        assert_eq!(code, 1);
        assert!(out.contains("good.xml: well-formed"), "{out}");
        assert!(err.contains("not valid UTF-8"), "{err}");
        for command in [
            Command::Format { file: odd.clone(), options: json!({}), root: None, mode: FormatMode::Print },
            Command::Sample { file: odd.clone(), options: json!({}), out: None, force: false, root: None },
            Command::Infer { files: vec![odd.clone()], options: json!({}), out: None, force: false, root: None },
            Command::Validate { files: vec![odd.clone()], schema: Some(odd.clone()), xsd_version: None, root: None, json: false },
        ] {
            let (code, _, err) = run(command);
            assert_eq!(code, 1);
            assert!(err.contains("UTF-8"), "{err}");
        }
    }

    #[test]
    fn version_and_help_print_and_succeed() {
        let (code, out, _) = run(Command::Version);
        assert_eq!((code, out.trim()), (0, format!("xmlcraft-cli {}", env!("CARGO_PKG_VERSION")).as_str()));
        let (code, out, _) = run(Command::Help);
        assert_eq!(code, 0);
        assert!(out.contains("xmlcraft-cli run <tool>"));
    }

    #[test]
    fn tools_lists_names_and_json_schemas() {
        let (code, out, _) = run(Command::Tools { json: false });
        assert_eq!(code, 0);
        assert!(out.lines().any(|l| l.starts_with("app_info")));
        let (_, out, _) = run(Command::Tools { json: true });
        let list: Value = serde_json::from_str(&out).expect("JSON");
        assert!(list.as_array().is_some_and(|l| l.iter().all(|t| t["input_schema"]["type"] == "object")));
    }

    #[test]
    fn run_prints_the_tools_json_and_reports_failures_on_stderr() {
        let (code, out, _) = run(Command::Run { tool: "app_info".into(), args: json!({}), root: None, allow_ai: false });
        assert_eq!(code, 0);
        assert_eq!(serde_json::from_str::<Value>(&out).expect("JSON")["name"], "XmlCraft");
        let (code, out, err) = run(Command::Run { tool: "no_such_tool".into(), args: json!({}), root: None, allow_ai: false });
        assert_eq!((code, out.as_str()), (1, ""));
        assert!(err.contains("unknown tool"), "{err}");
        let (code, _, err) = run(Command::Run { tool: "command_list".into(), args: json!({"menu": "Nope"}), root: None, allow_ai: false });
        assert_eq!(code, 1);
        assert!(err.contains("expected one of"), "{err}");
        let (code, _, err) = run(Command::Run { tool: "app_info".into(), args: json!({}), root: Some("/no/such/folder".into()), allow_ai: false });
        assert_eq!(code, 1);
        assert!(err.contains("cannot be used"), "{err}");
    }

    #[test]
    fn a_script_runs_and_its_exit_code_says_whether_every_step_worked() {
        let dir = tempfile::tempdir().expect("temp dir");
        let good = dir.path().join("good.json");
        std::fs::write(&good, r#"[{"tool": "app_info"}, {"tool": "command_list", "args": {"menu": "File"}}]"#).expect("write");
        let (code, out, _) = run(Command::Script { file: good, root: None, keep_going: false, allow_ai: false });
        assert_eq!(code, 0);
        let results: Value = serde_json::from_str(&out).expect("JSON");
        assert_eq!(results.as_array().map(Vec::len), Some(2));
        assert!(results.as_array().is_some_and(|r| r.iter().all(|s| s["ok"] == true)));
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, r#"[{"tool": "app_info"}, {"tool": "nope"}, {"tool": "app_info"}]"#).expect("write");
        let (code, out, _) = run(Command::Script { file: bad.clone(), root: None, keep_going: false, allow_ai: false });
        assert_eq!(code, 1);
        assert_eq!(serde_json::from_str::<Value>(&out).expect("JSON").as_array().map(Vec::len), Some(2), "stopped at the failure");
        let (_, out, _) = run(Command::Script { file: bad, root: None, keep_going: true, allow_ai: false });
        assert_eq!(serde_json::from_str::<Value>(&out).expect("JSON").as_array().map(Vec::len), Some(3));
    }

    #[test]
    fn a_bad_script_file_is_explained() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (code, _, err) = run(Command::Script { file: dir.path().join("missing.json"), root: None, keep_going: false, allow_ai: false });
        assert_eq!(code, 1);
        assert!(err.contains("missing.json"), "{err}");
        let junk = dir.path().join("junk.json");
        std::fs::write(&junk, "{not json").expect("write");
        let (_, _, err) = run(Command::Script { file: junk, root: None, keep_going: false, allow_ai: false });
        assert!(err.contains("is not JSON"), "{err}");
        let shape = dir.path().join("shape.json");
        std::fs::write(&shape, "42").expect("write");
        let (_, _, err) = run(Command::Script { file: shape, root: None, keep_going: false, allow_ai: false });
        assert!(err.contains("array of steps"), "{err}");
    }

    #[test]
    fn ui_talks_to_a_control_server_and_saves_pictures() {
        use std::sync::mpsc::channel;
        use xmlcraft_automation::control::{Reply, serve, write_endpoint_file};
        let endpoint = serve(|method: &str, params: Value| {
            let (tx, rx) = channel::<Reply>();
            let _ = tx.send(match method {
                "ui.state" => Ok(json!({ "echo": params })),
                "ui.screenshot" => Ok(json!({ "png_base64": "iVBORw0KGgo=", "width": 1, "height": 1 })),
                other => Err(format!("unknown method {other}")),
            });
            rx
        })
        .expect("serves");
        let dir = tempfile::tempdir().expect("temp dir");
        let control = dir.path().join("control.json");
        write_endpoint_file(&control, &endpoint).expect("control file");
        let ui = |method: &str, params: Value, out: Option<PathBuf>| Command::Ui { control: control.clone(), method: method.into(), params, out };

        let (code, out, _) = run(ui("ui.state", json!({"a": 1}), None));
        assert_eq!(code, 0);
        assert_eq!(serde_json::from_str::<Value>(&out).expect("JSON")["echo"], json!({"a": 1}));

        let (code, _, err) = run(ui("ui.screenshot", json!({}), None));
        assert_eq!(code, 1);
        assert!(err.contains("--out"), "{err}");
        let png = dir.path().join("shot.png");
        let (code, out, _) = run(ui("ui.screenshot", json!({}), Some(png.clone())));
        assert_eq!(code, 0);
        assert_eq!(std::fs::read(&png).expect("saved"), [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        let reply: Value = serde_json::from_str(&out).expect("JSON");
        assert!(reply.get("png_base64").is_none() && reply["saved"].is_string(), "the base64 is not printed: {reply}");

        let (code, _, err) = run(ui("ui.nope", json!({}), None));
        assert_eq!(code, 1);
        assert!(err.contains("unknown method"), "{err}");
        let (code, _, err) = run(Command::Ui { control: dir.path().join("missing.json"), method: "ui.state".into(), params: json!({}), out: None });
        assert_eq!(code, 1);
        assert!(err.contains("missing.json"), "{err}");
    }

    #[test]
    fn check_and_format_options_parse() {
        assert_eq!(
            parse(&args("check a.xml b.xml --json --root r")),
            Ok(Command::Check { files: vec!["a.xml".into(), "b.xml".into()], root: Some("r".into()), json: true })
        );
        assert_eq!(
            parse(&args("format a.xml --minify --indent 4 --blank-lines remove --check")),
            Ok(Command::Format {
                file: "a.xml".into(),
                options: json!({"minify": true, "indent": 4, "blank_lines": "remove"}),
                root: None,
                mode: FormatMode::Check
            })
        );
        assert_eq!(
            parse(&args("format a.xml --tabs --in-place")),
            Ok(Command::Format { file: "a.xml".into(), options: json!({"tabs": true}), root: None, mode: FormatMode::InPlace })
        );
    }

    #[test]
    fn check_prints_problems_as_file_line_column_and_sets_the_exit_code() {
        let dir = tempfile::tempdir().expect("temp dir");
        let good = dir.path().join("good.xml");
        let bad = dir.path().join("bad.xml");
        std::fs::write(&good, "<a/>").expect("writes");
        std::fs::write(&bad, "<a>\n  <b></c>\n</a>").expect("writes");
        let (good, bad) = (good.to_str().expect("utf-8").to_owned(), bad.to_str().expect("utf-8").to_owned());
        let (code, out, _) = run(Command::Check { files: vec![(&good).into()], root: None, json: false });
        assert_eq!((code, out.trim()), (0, format!("{good}: well-formed").as_str()));
        let (code, out, _) = run(Command::Check { files: vec![(&good).into(), (&bad).into()], root: None, json: false });
        assert_eq!(code, 1);
        assert!(out.contains(&format!("{bad}:2:6: error: The end tag </c> does not match the start tag <b>.")), "{out}");
        let (code, out, _) = run(Command::Check { files: vec![(&bad).into()], root: None, json: true });
        assert_eq!(code, 1);
        assert_eq!(serde_json::from_str::<Value>(&out).expect("JSON")[0]["result"]["errors"], 1);
        let (code, _, err) = run(Command::Check { files: vec![format!("{good}.missing").into()], root: None, json: false });
        assert_eq!(code, 1);
        assert!(err.contains("missing"), "{err}");
    }

    #[test]
    fn a_dtd_file_is_checked_and_validated_as_a_dtd() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = |name: &str, text: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, text).expect("writes");
            p.to_str().expect("utf-8").to_owned()
        };
        path("inline.mod", "<!ENTITY % inline \"#PCDATA | b\">\n<!ELEMENT b (#PCDATA)>\n<!ELEMENT b ANY>\n");
        let good = path(
            "note.dtd",
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!ELEMENT note (#PCDATA)>\n<![INCLUDE[ <!ATTLIST note id ID #IMPLIED> ]]>\n",
        );
        let bad = path("bad.dtd", "<!ELEMENT note (to, from>\n<!ELEMENT to (#PCDATA)>\n");
        let driver = path("main.dtd", "<!ENTITY % m SYSTEM \"inline.mod\">\n%m;\n<!ELEMENT p (%inline;)*>\n");
        // Not "no root element" and "unexpected '<!'" on every declaration: a DTD has no syntax errors, and is not called well-formed.
        let (code, out, _) = run(Command::Check { files: vec![(&good).into()], root: None, json: false });
        assert_eq!((code, out.trim()), (0, format!("{good}: no syntax errors").as_str()));
        let (code, out, _) = run(Command::Check { files: vec![(&bad).into()], root: None, json: false });
        assert_eq!((code, out.trim().lines().count()), (1, 1), "{out}");
        assert!(out.starts_with(&format!("{bad}:1:25: error: The content model is malformed")), "{out}");
        let (code, out, _) = run(Command::Validate { files: vec![good.into()], schema: None, xsd_version: None, root: None, json: false });
        assert_eq!(code, 0, "{out}");
        // Validating reads the module it references: what is wrong there is there.
        let (code, out, _) = run(Command::Validate { files: vec![driver.into()], schema: None, xsd_version: None, root: None, json: false });
        assert_eq!(code, 1);
        assert!(out.contains("inline.mod:3:") && out.contains("declared more than once"), "{out}");
    }

    #[test]
    fn a_list_of_problems_that_is_cut_short_says_how_many_there_are() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("many.xml");
        std::fs::write(&path, format!("<!DOCTYPE r [<!ELEMENT r EMPTY>]>\n<r>{}</r>", "<x/>".repeat(600))).expect("writes");
        let (code, _, err) = run(Command::Validate { files: vec![path], schema: None, xsd_version: None, root: None, json: false });
        assert_eq!(code, 1);
        assert!(err.contains("only the first 500 problems are listed"), "{err}");
    }

    #[test]
    fn validate_checks_against_the_dtd_and_names_the_file_a_problem_is_in() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = |name: &str, text: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, text).expect("writes");
            p.to_str().expect("utf-8").to_owned()
        };
        path("r.dtd", "<!ELEMENT r (a)>\n<!ELEMENT a EMPTY>\n<!ATTLIST a x ID #FIXED 'v'>");
        let good = path("good.xml", "<!DOCTYPE r [<!ELEMENT r EMPTY>]><r/>");
        let bad = path("bad.xml", "<!DOCTYPE r [<!ELEMENT r EMPTY>]>\n<r>text</r>");
        let external = path("external.xml", "<!DOCTYPE r SYSTEM \"r.dtd\">\n<r><a/></r>");
        let (code, out, _) = run(Command::Validate { files: vec![(&good).into()], schema: None, xsd_version: None, root: None, json: false });
        assert_eq!((code, out.trim()), (0, format!("{good}: valid").as_str()));
        let (code, out, _) = run(Command::Validate { files: vec![(&bad).into()], schema: None, xsd_version: None, root: None, json: false });
        assert_eq!(code, 1);
        assert!(out.contains(&format!("{bad}:2:4: error: The element 'r' is declared EMPTY, but it has content.")), "{out}");
        // A well-formedness check does not look at validity.
        assert_eq!(run(Command::Check { files: vec![(&bad).into()], root: None, json: false }).0, 0);
        // A problem in the DTD's own file is named by that file and its line.
        let (code, out, _) = run(Command::Validate { files: vec![external.into()], schema: None, xsd_version: None, root: None, json: false });
        assert_eq!(code, 1);
        assert!(out.contains("r.dtd:3:") && out.contains("must be #IMPLIED or #REQUIRED"), "{out}");
        let (code, out, _) = run(Command::Validate { files: vec![bad.into()], schema: None, xsd_version: None, root: None, json: true });
        assert_eq!((code, serde_json::from_str::<Value>(&out).expect("JSON")[0]["result"]["valid"].clone()), (1, json!(false)));
        assert_eq!(
            parse(&args("validate a.xml --json")),
            Ok(Command::Validate { files: vec!["a.xml".into()], schema: None, xsd_version: None, root: None, json: true })
        );
        assert!(parse(&args("validate")).expect_err("no file").contains("validate needs at least one file"));
    }

    #[test]
    fn validate_checks_against_an_xml_schema_given_or_named() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = |name: &str, text: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, text).expect("writes");
            p.to_str().expect("utf-8").to_owned()
        };
        let xsd = path(
            "r.xsd",
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#,
        );
        let good = path("good.xml", "<r><a>1</a></r>");
        let bad = path("bad.xml", "<r>\n  <a>one</a>\n</r>");
        let named =
            path("named.xml", r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="r.xsd"><a>x</a></r>"#);
        let validate = |files: Vec<String>, schema: Option<String>, root: Option<PathBuf>, json| {
            let files = files.into_iter().map(PathBuf::from).collect();
            run(Command::Validate { files, schema: schema.map(PathBuf::from), xsd_version: None, root, json })
        };
        let (code, out, _) = validate(vec![good.clone()], Some(xsd.clone()), None, false);
        assert_eq!((code, out.trim()), (0, format!("{good}: valid").as_str()));
        let (code, out, _) = validate(vec![bad.clone()], Some(xsd.clone()), None, false);
        assert_eq!(code, 1);
        assert!(out.contains(&format!("{bad}:2:4: error: The value of the element 'a' is not valid")) && !out.contains(": valid"), "{out}");
        // The schema a document names is followed when none is given.
        let (code, out, _) = validate(vec![named.clone()], None, None, false);
        assert_eq!(code, 1);
        assert!(out.contains(&format!("{named}:")), "{out}");
        // A relative schema is read from the root, as the files are.
        let (code, out, _) = validate(vec!["good.xml".into()], Some("r.xsd".into()), Some(dir.path().to_path_buf()), false);
        assert_eq!((code, out.trim()), (0, "good.xml: valid"));
        // A schema with an error in a part the document does not use still has an error: the problem names the schema's file, and the
        // exit code says so, though the document itself was found valid.
        let flawed = path(
            "flawed.xsd",
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/><xs:element name="unused" type="nope"/></xs:schema>"#,
        );
        let plain = path("plain.xml", "<r>x</r>");
        let (code, out, _) = validate(vec![plain.clone()], Some(flawed.clone()), None, false);
        assert_eq!(code, 1);
        assert!(out.contains(&format!("{flawed}:1:127: error: The type 'nope' is not defined.")) && !out.contains(": valid"), "{out}");
        // A schema that cannot be read leaves the document unchecked: that is not "valid".
        let (code, out, err) = validate(vec![good.clone()], Some(format!("{xsd}.missing")), None, false);
        assert_eq!(code, 1);
        assert!(!out.contains("valid") && err.contains(&good), "{out} / {err}");
        // A schema that is not inside the root is refused.
        let outside = tempfile::tempdir().expect("temp dir");
        let elsewhere = outside.path().join("r.xsd");
        std::fs::copy(&xsd, &elsewhere).expect("copies");
        let (code, out, err) =
            validate(vec!["good.xml".into()], Some(elsewhere.to_str().expect("utf-8").to_owned()), Some(dir.path().to_path_buf()), false);
        assert_eq!(code, 1);
        assert!(!out.contains("valid") && !err.is_empty(), "{out} / {err}");
        // JSON carries the verdict too.
        let (code, out, _) = validate(vec![good], Some(xsd), None, true);
        let result = serde_json::from_str::<Value>(&out).expect("JSON");
        assert_eq!((code, result[0]["result"]["kind"].clone(), result[0]["result"]["valid"].clone()), (0, json!("xsd"), json!(true)));
        // Only `validate` takes a schema.
        assert_eq!(
            parse(&args("validate a.xml --schema s.xsd --root r")),
            Ok(Command::Validate {
                files: vec!["a.xml".into()],
                schema: Some("s.xsd".into()),
                xsd_version: None,
                root: Some("r".into()),
                json: false
            })
        );
        assert!(parse(&args("check a.xml --schema s.xsd")).expect_err("check has no schema").contains("unknown option --schema"));
        assert!(parse(&args("validate a.xml --schema")).expect_err("needs a value").contains("--schema needs a value"));
    }

    #[test]
    fn validate_reads_a_schema_by_the_xsd_version_given() {
        assert_eq!(
            parse(&args("validate a.xml --xsd-version 1.1")),
            Ok(Command::Validate { files: vec!["a.xml".into()], schema: None, xsd_version: Some("1.1".into()), root: None, json: false })
        );
        assert!(parse(&args("validate a.xml --xsd-version 2")).expect_err("not a version").contains("auto, 1.0 or 1.1"));
        assert!(parse(&args("check a.xml --xsd-version 1.1")).expect_err("check reads no schema").contains("unknown option --xsd-version"));
        let dir = tempfile::tempdir().expect("temp dir");
        let write = |name: &str, text: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, text).expect("writes");
            p.to_str().expect("utf-8").to_owned()
        };
        let xsd = write(
            "a.xsd",
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"a\"><xs:complexType><xs:sequence/>\
             <xs:assert test=\"true()\"/></xs:complexType></xs:element></xs:schema>",
        );
        let doc = write("a.xml", "<a/>");
        let run_with = |version: Option<&str>| {
            run(Command::Validate {
                files: vec![(&doc).into()],
                schema: Some((&xsd).into()),
                xsd_version: version.map(str::to_owned),
                root: None,
                json: false,
            })
        };
        // As 1.0 the assertion is a mistake of the schema; as 1.1 it is checked (and holds).
        let (code, out, _) = run_with(None);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("not allowed"), "{out}");
        let (code, out, _) = run_with(Some("1.1"));
        assert_eq!(code, 0, "{out}");
    }

    #[test]
    fn infer_prints_one_file_and_writes_several_without_replacing_what_is_there() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = |name: &str, text: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, text).expect("writes");
            p.to_str().expect("utf-8").to_owned()
        };
        let one = path("one.xml", "<order id=\"7\"><item>Tea</item></order>");
        let two = path("two.xml", "<p:r xmlns:p=\"urn:p\" xmlns:q=\"urn:q\"><q:a/></p:r>");
        let infer = |files: Vec<String>, options: Value, out: Option<PathBuf>, force: bool, root: Option<PathBuf>| {
            let files = files.into_iter().map(PathBuf::from).collect();
            run(Command::Infer { files, options, out, force, root })
        };
        // One file goes to standard output.
        let (code, out, _) = infer(vec![one.clone()], json!({}), None, false, None);
        assert_eq!(code, 0);
        assert!(out.starts_with("<?xml") && out.contains("<xs:element name=\"order\">"), "{out}");
        let (_, dtd, _) = infer(vec![one.clone()], json!({ "output": "dtd" }), None, false, None);
        assert!(dtd.contains("<!ELEMENT order (item)>"), "{dtd}");
        // Two namespaces are two files: they need a place to go.
        let (code, out, err) = infer(vec![two.clone()], json!({}), None, false, None);
        assert_eq!((code, out.as_str()), (1, ""));
        assert!(err.contains("2 files") && err.contains("--out"), "{err}");
        let target = dir.path().join("schemas");
        let (code, out, _) = infer(vec![two.clone()], json!({}), Some(target.clone()), false, None);
        assert_eq!(code, 0);
        assert_eq!(out.lines().count(), 2, "{out}");
        assert_eq!(std::fs::read_dir(&target).expect("made").count(), 2);
        // A second run does not replace them; --force does.
        let (code, _, err) = infer(vec![two.clone()], json!({}), Some(target.clone()), false, None);
        assert_eq!(code, 1);
        assert!(err.contains("exists") && err.contains("--force"), "{err}");
        let (code, _, _) = infer(vec![two.clone()], json!({}), Some(target), true, None);
        assert_eq!(code, 0);
        // A document that is not well-formed, and one that is not there.
        let broken = path("broken.xml", "<a><b></a>");
        let (code, _, err) = infer(vec![one.clone(), broken], json!({}), None, false, None);
        assert_eq!(code, 1);
        assert!(err.contains("Document 2 is not well-formed"), "{err}");
        let (code, _, err) = infer(vec![format!("{one}.missing")], json!({}), None, false, None);
        assert_eq!(code, 1);
        assert!(err.contains("missing"), "{err}");
    }

    #[test]
    fn infer_writes_only_inside_the_root() {
        let inside = tempfile::tempdir().expect("temp dir");
        let outside = tempfile::tempdir().expect("temp dir");
        std::fs::write(inside.path().join("a.xml"), "<a/>").expect("writes");
        let infer = |out: PathBuf| {
            run(Command::Infer {
                files: vec!["a.xml".into()],
                options: json!({}),
                out: Some(out),
                force: false,
                root: Some(inside.path().to_path_buf()),
            })
        };
        let (code, _, err) = infer(outside.path().join("schemas"));
        assert_eq!(code, 1);
        assert!(!outside.path().join("schemas").exists(), "nothing was made outside the root: {err}");
        let (code, out, _) = infer(inside.path().join("schemas"));
        assert_eq!(code, 0, "{out}");
        assert!(inside.path().join("schemas").join("schema.xsd").is_file());
    }

    #[test]
    fn sample_prints_or_writes_the_document_and_says_what_it_could_not_make() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = |name: &str, text: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, text).expect("writes");
            p.to_str().expect("utf-8").to_owned()
        };
        let xsd = path(
            "order.xsd",
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="order"><xs:complexType><xs:sequence><xs:element name="id" type="xs:int"/><xs:element name="item" type="xs:string" maxOccurs="unbounded"/></xs:sequence></xs:complexType></xs:element><xs:element name="other" type="xs:string"/></xs:schema>"#,
        );
        let sample = |file: &str, options: Value, out: Option<PathBuf>, force: bool| {
            run(Command::Sample { file: file.into(), options, out, force, root: None })
        };
        let (code, out, err) = sample(&xsd, json!({}), None, false);
        assert_eq!((code, err.as_str()), (0, ""));
        assert!(out.starts_with("<?xml") && out.contains("<order>") && out.contains("<id>1</id>"), "{out}");
        let (_, other, _) = sample(&xsd, json!({ "root": "other", "fill": "named" }), None, false);
        assert!(other.contains("<other>other</other>"), "{other}");
        let (_, hinted, _) = sample(&xsd, json!({ "schema_location": xsd }), None, false);
        assert!(hinted.contains("xsi:noNamespaceSchemaLocation="), "{hinted}");
        // Into a file, which is not replaced without --force.
        let target = dir.path().join("made.xml");
        let (code, out, _) = sample(&xsd, json!({}), Some(target.clone()), false);
        assert_eq!(code, 0);
        assert_eq!(out.trim(), target.display().to_string());
        assert!(std::fs::read_to_string(&target).expect("written").contains("<order>"));
        let (code, _, err) = sample(&xsd, json!({}), Some(target.clone()), false);
        assert_eq!(code, 1);
        assert!(err.contains("exists") && err.contains("--force"), "{err}");
        assert_eq!(sample(&xsd, json!({}), Some(target), true).0, 0);
        // A value that cannot be made is a warning on standard error, and the document is still printed.
        let never = path(
            "never.xsd",
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="t"><xs:restriction base="xs:string"><xs:pattern value="[a-z]{3}"/><xs:maxLength value="1"/></xs:restriction></xs:simpleType><xs:element name="r" type="t"/></xs:schema>"#,
        );
        let (code, out, err) = sample(&never, json!({}), None, false);
        assert_eq!(code, 0);
        assert!(err.contains("warning") && out.contains("<r/>"), "{err} / {out}");
        // A schema that is not there, and one that is broken.
        let (code, _, err) = sample(&format!("{xsd}.missing"), json!({}), None, false);
        assert_eq!(code, 1);
        assert!(err.contains("missing"), "{err}");
        let broken =
            path("broken.xsd", r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="nothing"/></xs:schema>"#);
        let (code, _, err) = sample(&broken, json!({}), None, false);
        assert_eq!(code, 1);
        assert!(err.contains("error"), "{err}");
    }

    #[test]
    fn sample_writes_only_inside_the_root() {
        let inside = tempfile::tempdir().expect("temp dir");
        let outside = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            inside.path().join("s.xsd"),
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#,
        )
        .expect("writes");
        let sample = |out: PathBuf| {
            run(Command::Sample { file: "s.xsd".into(), options: json!({}), out: Some(out), force: false, root: Some(inside.path().to_path_buf()) })
        };
        let (code, _, _) = sample(outside.path().join("made.xml"));
        assert_eq!(code, 1);
        assert!(!outside.path().join("made.xml").exists());
        let (code, out, _) = sample(inside.path().join("made.xml"));
        assert_eq!(code, 0, "{out}");
        assert!(inside.path().join("made.xml").is_file());
    }

    #[test]
    fn sample_options_parse() {
        assert_eq!(
            parse(&args(
                "sample s.xsd --element order --no-optional --repeat 3 --rotate --named --max-depth 2 --kind dtd --location --out o.xml --force --root r"
            )),
            Ok(Command::Sample {
                file: "s.xsd".into(),
                options: json!({ "root": "order", "kind": "dtd", "repeat": 3, "max_depth": 2, "optional": false, "choice": "rotate", "fill": "named", "schema_location": "s.xsd" }),
                out: Some("o.xml".into()),
                force: true,
                root: Some("r".into())
            })
        );
        for bad in ["sample", "sample a b", "sample s.xsd --kind json", "sample s.xsd --repeat many", "sample s.xsd --force", "sample s.xsd --nope"] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn infer_options_parse() {
        assert_eq!(
            parse(&args("infer a.xml b.xml --dtd --no-types --no-enumerations --bounded --out o --force --root r")),
            Ok(Command::Infer {
                files: vec!["a.xml".into(), "b.xml".into()],
                options: json!({ "output": "dtd", "types": false, "enumerations": false, "unbounded": false }),
                out: Some("o".into()),
                force: true,
                root: Some("r".into())
            })
        );
        assert_eq!(
            parse(&args("infer a.xml --layout venetian-blind")),
            Ok(Command::Infer { files: vec!["a.xml".into()], options: json!({ "layout": "venetian-blind" }), out: None, force: false, root: None })
        );
        for bad in ["infer", "infer a.xml --layout ziggurat", "infer a.xml --dtd --layout salami-slice", "infer a.xml --force", "infer a.xml --nope"]
        {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn format_prints_checks_and_rewrites_in_place_keeping_the_files_style() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.xml");
        let file = path.to_str().expect("utf-8").to_owned();
        std::fs::write(&path, "\u{FEFF}<a><b/></a>\r\n").expect("writes");
        let format = |options: Value, mode| Command::Format { file: (&file).into(), options, root: None, mode };
        // Printing writes nothing; the text is exact.
        let (code, out, _) = run(format(json!({}), FormatMode::Print));
        assert_eq!((code, out.as_str()), (0, "<a>\r\n  <b/>\r\n</a>\r\n"));
        assert_eq!(std::fs::read(&path).expect("reads"), "\u{FEFF}<a><b/></a>\r\n".as_bytes());
        // --check says so by the exit code.
        let (code, out, err) = run(format(json!({}), FormatMode::Check));
        assert_eq!((code, out.as_str()), (1, ""));
        assert!(err.contains("would be reformatted"), "{err}");
        // In place: the byte-order mark and the CRLFs stay.
        let (code, _, _) = run(format(json!({}), FormatMode::InPlace));
        assert_eq!(code, 0);
        assert_eq!(std::fs::read(&path).expect("reads"), "\u{FEFF}<a>\r\n  <b/>\r\n</a>\r\n".as_bytes());
        let (code, _, _) = run(format(json!({}), FormatMode::Check));
        assert_eq!(code, 0, "formatted already");
        // Minify, and a document that is not well-formed is refused without touching the file.
        let (_, out, _) = run(format(json!({"minify": true}), FormatMode::Print));
        assert_eq!(out, "<a><b/></a>");
        std::fs::write(&path, "<a><b></a>").expect("writes");
        for mode in [FormatMode::Print, FormatMode::Check, FormatMode::InPlace] {
            let (code, _, err) = run(format(json!({}), mode));
            assert_eq!(code, 1);
            assert!(err.contains("not well-formed"), "{err}");
        }
        assert_eq!(std::fs::read(&path).expect("reads"), b"<a><b></a>");
    }

    #[test]
    fn a_file_with_invalid_bytes_is_not_reported_well_formed_printed_or_rewritten() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("bad.xml");
        let original: &[u8] = b"<a>\n  <b/>\n</a><!-- \xFF -->";
        std::fs::write(&path, original).expect("writes");
        let file = path.to_str().expect("utf-8").to_owned();
        let (code, _, err) = run(Command::Check { files: vec![(&file).into()], root: None, json: false });
        assert_eq!(code, 1, "the text is well-formed but it is not the file");
        assert!(err.contains("not valid in its encoding"), "{err}");
        let (code, out, err) = run(Command::Format { file: (&file).into(), options: json!({"minify": true}), root: None, mode: FormatMode::Print });
        assert_eq!((code, out.as_str()), (1, ""));
        assert!(err.contains("nothing was printed"), "{err}");
        // In place, it would have to write the replacement character over the bad byte: refused.
        let (code, _, err) = run(Command::Format { file: file.into(), options: json!({"minify": true}), root: None, mode: FormatMode::InPlace });
        assert_eq!(code, 1);
        assert!(err.contains("not valid"), "{err}");
        assert_eq!(std::fs::read(&path).expect("reads"), original);
    }
}

#[cfg(test)]
mod folder_tests {
    use super::*;

    fn write(path: &std::path::Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("folder");
        }
        std::fs::write(path, text).expect("file");
    }

    fn run(command: Command) -> (u8, String, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(command, &mut out, &mut err);
        (code, String::from_utf8(out).expect("utf-8"), String::from_utf8(err).expect("utf-8"))
    }

    #[test]
    fn a_folder_is_checked_file_by_file_and_files_that_are_not_xml_are_left_out() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(&dir.path().join("a.xml"), "<a/>");
        write(&dir.path().join("b.xsd"), "<b/>");
        write(&dir.path().join("sub/c.xml"), "<c/>");
        write(&dir.path().join("note.txt"), "not XML");
        write(&dir.path().join("sub/notes.md"), "not XML either");
        let folder = dir.path().to_str().expect("utf-8").to_owned();
        let (code, out, err) = run(Command::Check { files: vec![folder.into()], root: None, json: true });
        assert_eq!(code, 0, "{err}");
        let results: Value = serde_json::from_str(&out).expect("JSON");
        let mut files: Vec<String> =
            results.as_array().expect("array").iter().filter_map(|r| r["file"].as_str()).map(|f| f.replace('\\', "/")).collect();
        files.sort();
        assert_eq!(files.len(), 3, "{files:?}");
        assert!(files[0].ends_with("/a.xml") && files[1].ends_with("/b.xsd") && files[2].ends_with("/sub/c.xml"), "{files:?}");
    }

    #[test]
    fn a_folder_with_no_xml_files_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(&dir.path().join("note.txt"), "not XML");
        let folder = dir.path().to_str().expect("utf-8").to_owned();
        let (code, _, err) = run(Command::Check { files: vec![folder.into()], root: None, json: false });
        assert_eq!(code, 1);
        assert!(err.contains("hold no XML files"), "{err}");
    }

    #[test]
    fn a_folder_under_the_root_is_named_relative_to_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        write(&dir.path().join("a.xml"), "<a/>");
        let (code, out, err) = run(Command::Check { files: vec![".".into()], root: Some(dir.path().to_path_buf()), json: false });
        assert_eq!(code, 0, "{err}");
        assert_eq!(out.trim(), "a.xml: well-formed");
    }

    #[test]
    fn a_folder_outside_the_root_is_not_walked_and_its_files_are_never_named() {
        let parent = tempfile::tempdir().expect("temp dir");
        let root = parent.path().join("root");
        write(&root.join("in.xml"), "<in/>");
        write(&parent.path().join("x/secret-name.xml"), "<s/>");
        let outside = parent.path().join("x");
        for typed in ["../x".to_owned(), outside.to_str().expect("utf-8").to_owned()] {
            let (code, out, err) = run(Command::Check { files: vec![(&typed).into()], root: Some(root.clone()), json: false });
            assert_eq!(code, 1, "{typed}: refused: {out}{err}");
            assert!(!out.contains("secret-name") && !err.contains("secret-name"), "{typed}: nothing under it is named: {out}{err}");
        }
    }
}
