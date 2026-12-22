//! XmlCraft's Avro codec: Apache Avro object container files (specification 1.11), read as text and written back.
//!
//! The text is JSON Lines. The first line is the file's metadata, with the schema as JSON (`{"avro.schema": …, "avro.codec":
//! "deflate"}`), and each further line is one record in the Avro JSON encoding. A text that was not changed is written as the bytes it
//! was read from; when the first line is unchanged, a block whose records are unchanged keeps its bytes.

mod binary;
mod schema;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;

use xmlcraft_json_syntax::{Data, Dialect, Options, Severity, Value};

use binary::{Reader, bytes_of, encode, put_bytes, put_long};
use schema::Schema;

/// The first bytes of an object container file.
pub const MAGIC: [u8; 4] = *b"Obj\x01";
/// The longest text a file is shown as.
pub const MAX_TEXT: usize = 128 * 1024 * 1024;
/// The most values one file is read as.
const MAX_VALUES: usize = 10_000_000;
/// How deep values and schemas nest.
const MAX_DEPTH: usize = 64;
/// The most bytes of a block once decompressed.
const MAX_BLOCK: usize = 64 * 1024 * 1024;
/// A new block is ended once it holds this many bytes.
const BLOCK_SIZE: usize = 64_000;
const SCHEMA_KEY: &str = "avro.schema";
const CODEC_KEY: &str = "avro.codec";

/// What is wrong, and on which line of the text (from 1) when writing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub message: String,
    pub line: Option<usize>,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(line) => write!(f, "line {line}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self { message, line: None }
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Codec {
    Null,
    Deflate,
}

#[derive(Clone, Debug)]
struct Block {
    /// The records it holds, counted from 0.
    records: Range<usize>,
    /// Its bytes in the file, the sync marker included.
    bytes: Range<usize>,
}

/// A file as it was read.
#[derive(Clone, Debug)]
pub struct Container {
    bytes: Vec<u8>,
    text: String,
    /// The bytes before the header's sync marker.
    header: usize,
    sync: [u8; 16],
    blocks: Vec<Block>,
}

impl Container {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The same file, known by the text it was written from (which may space its lines in another way than [`read`] does), so that
    /// writing that text again keeps every byte. A text with another number of lines than the file has records is not taken.
    #[must_use]
    pub fn with_text(mut self, text: String) -> Self {
        let records = self.blocks.last().map_or(0, |b| b.records.end);
        if written_lines(&text).count() == records.saturating_add(1) {
            self.text = text;
        }
        self
    }
}

/// The lines of a text that say something.
fn written_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|line| !line.trim().is_empty())
}

/// `text` as a JSON string.
fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `value` on one line.
fn write_json(value: &Value, out: &mut String) {
    match &value.data {
        Data::Null => out.push_str("null"),
        Data::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Data::Number(n) => out.push_str(n),
        Data::String(s) => write_string(s, out),
        Data::Array(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push_str(", ");
                }
                write_json(item, out);
            }
            out.push(']');
        }
        Data::Object(members) => {
            out.push('{');
            for (at, member) in members.iter().enumerate() {
                if at > 0 {
                    out.push_str(", ");
                }
                write_string(&member.key, out);
                out.push_str(": ");
                write_json(&member.value, out);
            }
            out.push('}');
        }
    }
}

fn parse_json(text: &str) -> Result<Value, String> {
    // (A union value is an object of its own, so JSON nests about twice as deep as the values do.)
    let options = Options { dialect: Dialect::Json, max_depth: MAX_DEPTH * 2 + 4, ..Options::default() };
    let read = xmlcraft_json_syntax::parse(text, &options);
    if let Some(problem) = read.diagnostics.iter().find(|d| d.severity() == Severity::Error) {
        return Err(format!("not JSON: {}", problem.message()));
    }
    read.root.ok_or_else(|| "not JSON".to_owned())
}

fn codec_of(name: Option<&[u8]>) -> Result<Codec, String> {
    match name {
        None | Some(b"null") => Ok(Codec::Null),
        Some(b"deflate") => Ok(Codec::Deflate),
        Some(other) => Err(format!("the codec {} is not supported (null and deflate are)", String::from_utf8_lossy(other))),
    }
}

fn schema_of(bytes: Option<&[u8]>) -> Result<(Schema, Value), String> {
    let bytes = bytes.ok_or("the file has no schema (avro.schema)")?;
    let text = std::str::from_utf8(bytes).map_err(|_| "the schema is not UTF-8")?;
    let value = parse_json(text).map_err(|e| format!("the schema is {e}"))?;
    Ok((Schema::parse(&value)?, value))
}

/// The first line of the text: the metadata, in the order of the file.
fn header_line(metadata: &[(String, Vec<u8>)], schema: &Value) -> String {
    let mut out = String::from("{");
    for (at, (key, value)) in metadata.iter().enumerate() {
        if at > 0 {
            out.push_str(", ");
        }
        write_string(key, &mut out);
        out.push_str(": ");
        if key == SCHEMA_KEY {
            write_json(schema, &mut out);
        } else if let Ok(text) = std::str::from_utf8(value) {
            write_string(text, &mut out);
        } else {
            out.push_str("{\"$bytes\": ");
            write_string(&value.iter().map(|b| char::from(*b)).collect::<String>(), &mut out);
            out.push('}');
        }
    }
    out.push('}');
    out
}

/// Read the object container file `bytes`.
pub fn read(bytes: &[u8]) -> Result<Container, Error> {
    let mut reader = Reader::new(bytes);
    if reader.take(MAGIC.len()).ok() != Some(&MAGIC[..]) {
        return Err("not an Avro object container file".into());
    }
    let mut metadata: Vec<(String, Vec<u8>)> = Vec::new();
    loop {
        let count = reader.items()?;
        if count == 0 {
            break;
        }
        for _ in 0..count {
            let key = reader.string()?.to_owned();
            let value = reader.bytes()?.to_vec();
            metadata.push((key, value));
        }
    }
    let header = reader.pos();
    let sync: [u8; 16] = reader.take(16)?.try_into().map_err(|_| "the header has no sync marker")?;
    let value_of = |key: &str| metadata.iter().rfind(|(k, _)| k == key).map(|(_, v)| v.as_slice());
    let (schema, declared) = schema_of(value_of(SCHEMA_KEY))?;
    let codec = codec_of(value_of(CODEC_KEY))?;
    let mut text = header_line(&metadata, &declared);
    text.push('\n');
    let mut blocks = Vec::new();
    let mut records = 0usize;
    let mut budget = MAX_VALUES;
    while !reader.at_end() {
        let start = reader.pos();
        let count = reader.length()?;
        let data = reader.bytes()?;
        if reader.take(16)? != sync {
            return Err("a block does not end with the sync marker of the file".into());
        }
        let inflated;
        let data = match codec {
            Codec::Null => data,
            Codec::Deflate => {
                inflated = miniz_oxide::inflate::decompress_to_vec_with_limit(data, MAX_BLOCK)
                    .map_err(|_| "a block cannot be decompressed (or is too large)")?;
                &inflated
            }
        };
        let mut block = Reader::new(data);
        let first = records;
        for _ in 0..count {
            block.value(&schema, &schema.root, &mut text, 0, &mut budget)?;
            text.push('\n');
            records = records.saturating_add(1);
        }
        if !block.at_end() {
            return Err("a block has bytes left after its records".into());
        }
        blocks.push(Block { records: first..records, bytes: start..reader.pos() });
    }
    if text.len() > MAX_TEXT {
        return Err("the file is too large to show".into());
    }
    Ok(Container { bytes: bytes.to_vec(), text, header, sync, blocks })
}

/// A sync marker for a new file: 16 bytes that are not likely to be in the data.
fn new_sync() -> [u8; 16] {
    use std::hash::{BuildHasher, RandomState};
    let half = |at: u64| u128::from(RandomState::new().hash_one(at));
    ((half(0) << 64) | half(1)).to_le_bytes()
}

/// End the block being built and write it.
fn flush(out: &mut Vec<u8>, records: &mut usize, data: &mut Vec<u8>, codec: Codec, sync: &[u8; 16]) {
    if *records == 0 {
        return;
    }
    put_long(i64::try_from(*records).unwrap_or(i64::MAX), out);
    match codec {
        Codec::Null => put_bytes(data, out),
        Codec::Deflate => put_bytes(&miniz_oxide::deflate::compress_to_vec(data, 6), out),
    }
    out.extend_from_slice(sync);
    data.clear();
    *records = 0;
}

/// The metadata a first line stands for.
fn metadata_of(line: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    let value = parse_json(line)?;
    let members = match &value.data {
        Data::Object(members) if value.get(SCHEMA_KEY).is_some() => members,
        _ => return Err("the first line has no schema: an object with \"avro.schema\" is expected".to_owned()),
    };
    members
        .iter()
        .map(|member| {
            let bytes = match &member.value.data {
                // The schema as it is written on the line.
                _ if member.key == SCHEMA_KEY => line.get(member.value.span.clone()).unwrap_or_default().as_bytes().to_vec(),
                Data::String(s) => s.as_bytes().to_vec(),
                _ => bytes_of(member.value.get("$bytes").ok_or_else(|| format!("{} is not a string", member.key))?)?,
            };
            Ok((member.key.clone(), bytes))
        })
        .collect()
}

/// The bytes of the file `text` stands for. `original` is the file the text was read from, when there is one.
pub fn write(text: &str, original: Option<&Container>) -> Result<Vec<u8>, Error> {
    if let Some(original) = original.filter(|o| o.text == text) {
        return Ok(original.bytes.clone());
    }
    let mut lines = text.lines().enumerate().filter(|(_, line)| !line.trim().is_empty());
    let (first, line) = lines.next().ok_or("the first line has the schema: {\"avro.schema\": …}")?;
    let at = |line: usize| move |message: String| Error { message, line: Some(line.saturating_add(1)) };
    let metadata = metadata_of(line).map_err(at(first))?;
    let value_of = |key: &str| metadata.iter().rfind(|(k, _)| k == key).map(|(_, v)| v.as_slice());
    let (schema, _) = schema_of(value_of(SCHEMA_KEY)).map_err(at(first))?;
    let codec = codec_of(value_of(CODEC_KEY)).map_err(at(first))?;

    // Blocks can be kept only under the header they were written with.
    let old: Vec<&str> = original.map(|o| written_lines(&o.text).collect()).unwrap_or_default();
    let kept = original.filter(|_| old.first() == Some(&line));
    let mut out = match kept.and_then(|o| o.bytes.get(..o.header)) {
        Some(header) => header.to_vec(),
        None => {
            let mut header = MAGIC.to_vec();
            if !metadata.is_empty() {
                put_long(i64::try_from(metadata.len()).unwrap_or(i64::MAX), &mut header);
                for (key, value) in &metadata {
                    put_bytes(key.as_bytes(), &mut header);
                    put_bytes(value, &mut header);
                }
            }
            put_long(0, &mut header);
            header
        }
    };
    let sync = original.map_or_else(new_sync, |o| o.sync);
    out.extend_from_slice(&sync);

    let records: Vec<(usize, &str)> = lines.collect();
    let blocks: &[Block] = kept.map_or(&[], |o| &o.blocks);
    let lines_of = |block: &Block| old.get(block.records.start.saturating_add(1)..block.records.end.saturating_add(1)).unwrap_or_default();
    let mut starting: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, block) in blocks.iter().enumerate() {
        if let Some(first) = lines_of(block).first() {
            starting.entry(first).or_default().push(index);
        }
    }
    let unchanged = |index: usize, from: usize| {
        let block = blocks.get(index)?;
        let lines = lines_of(block);
        let here = records.get(from..from.checked_add(lines.len())?)?;
        (!lines.is_empty() && here.iter().map(|(_, l)| *l).eq(lines.iter().copied())).then_some((block, lines.len()))
    };
    let (mut next, mut position) = (0usize, 0usize);
    let (mut held, mut data) = (0usize, Vec::new());
    while let Some((number, record)) = records.get(position).copied() {
        // The block that comes next in the file first; then any that starts with this record.
        let found = unchanged(next, position)
            .map(|f| (next, f))
            .or_else(|| starting.get(record)?.iter().take(32).find_map(|index| unchanged(*index, position).map(|f| (*index, f))));
        if let Some((index, (block, count))) = found {
            flush(&mut out, &mut held, &mut data, codec, &sync);
            out.extend_from_slice(original.and_then(|o| o.bytes.get(block.bytes.clone())).unwrap_or_default());
            next = index.saturating_add(1);
            position = position.saturating_add(count);
            continue;
        }
        let value = parse_json(record).map_err(at(number))?;
        encode(&schema, &schema.root, &value, &mut data, 0).map_err(at(number))?;
        held = held.saturating_add(1);
        position = position.saturating_add(1);
        if data.len() >= BLOCK_SIZE {
            flush(&mut out, &mut held, &mut data, codec, &sync);
        }
    }
    flush(&mut out, &mut held, &mut data, codec, &sync);
    Ok(out)
}
