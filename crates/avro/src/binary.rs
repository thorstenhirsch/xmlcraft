//! The binary encoding: values are read to their JSON encoding and written from it.

use std::fmt::Write as _;

use xmlcraft_json_syntax::{Data, Member, Value};

use crate::schema::{Named, Schema, Type};
use crate::{MAX_DEPTH, MAX_TEXT, write_string};

pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

const CUT: &str = "the data ends in the middle of a value";

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn at_end(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(count).ok_or(CUT)?;
        let bytes = self.data.get(self.pos..end).ok_or(CUT)?;
        self.pos = end;
        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8, String> {
        self.take(1)?.first().copied().ok_or_else(|| CUT.to_owned())
    }

    /// A zig-zag number of variable length.
    pub fn long(&mut self) -> Result<i64, String> {
        let mut number = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            // (The tenth byte has one bit left to give.)
            if shift == 63 && byte > 1 {
                break;
            }
            number |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok((number >> 1) as i64 ^ -((number & 1) as i64));
            }
        }
        Err("a number is longer than a long".to_owned())
    }

    pub fn length(&mut self) -> Result<usize, String> {
        usize::try_from(self.long()?).map_err(|_| "a length is negative".to_owned())
    }

    pub fn bytes(&mut self) -> Result<&'a [u8], String> {
        let length = self.length()?;
        self.take(length)
    }

    pub fn string(&mut self) -> Result<&'a str, String> {
        std::str::from_utf8(self.bytes()?).map_err(|_| "a string is not UTF-8".to_owned())
    }

    /// The count of the next block of an array or a map; zero ends it.
    pub fn items(&mut self) -> Result<u64, String> {
        let count = self.long()?;
        if count < 0 {
            // A negative count is followed by the size of the block in bytes.
            self.long()?;
        }
        Ok(count.unsigned_abs())
    }

    /// The next value of type `of`, written to `out` as JSON. `budget` is how many values may still be read.
    pub fn value(&mut self, schema: &Schema, of: &Type, out: &mut String, depth: usize, budget: &mut usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err("a value nests too deeply".to_owned());
        }
        *budget = budget.checked_sub(1).ok_or("the file has too many values to show")?;
        if out.len() > MAX_TEXT {
            return Err("the file is too large to show".to_owned());
        }
        let deeper = depth.saturating_add(1);
        match of {
            Type::Null => out.push_str("null"),
            Type::Boolean => match self.byte()? {
                0 => out.push_str("false"),
                1 => out.push_str("true"),
                _ => return Err("a boolean is neither 0 nor 1".to_owned()),
            },
            Type::Int => {
                let number = i32::try_from(self.long()?).map_err(|_| "an int is out of range")?;
                let _ = write!(out, "{number}");
            }
            Type::Long => {
                let number = self.long()?;
                let _ = write!(out, "{number}");
            }
            Type::Float => {
                let number = f32::from_le_bytes(self.take(4)?.try_into().map_err(|_| CUT)?);
                if number.is_finite() {
                    let _ = write!(out, "{number:?}");
                } else {
                    push_special(f64::from(number), out);
                }
            }
            Type::Double => {
                let number = f64::from_le_bytes(self.take(8)?.try_into().map_err(|_| CUT)?);
                if number.is_finite() {
                    let _ = write!(out, "{number:?}");
                } else {
                    push_special(number, out);
                }
            }
            Type::Bytes => push_bytes(self.bytes()?, out),
            Type::String => write_string(self.string()?, out),
            Type::Array(item) => {
                out.push('[');
                let mut first = true;
                loop {
                    let count = self.items()?;
                    if count == 0 {
                        break;
                    }
                    for _ in 0..count {
                        if !std::mem::take(&mut first) {
                            out.push_str(", ");
                        }
                        self.value(schema, item, out, deeper, budget)?;
                    }
                }
                out.push(']');
            }
            Type::Map(item) => {
                out.push('{');
                let mut first = true;
                loop {
                    let count = self.items()?;
                    if count == 0 {
                        break;
                    }
                    for _ in 0..count {
                        if !std::mem::take(&mut first) {
                            out.push_str(", ");
                        }
                        write_string(self.string()?, out);
                        out.push_str(": ");
                        self.value(schema, item, out, deeper, budget)?;
                    }
                }
                out.push('}');
            }
            Type::Union(branches) => {
                let index = self.length()?;
                let branch = branches.get(index).ok_or("a union names a branch it does not have")?;
                if matches!(branch, Type::Null) {
                    out.push_str("null");
                } else {
                    out.push('{');
                    write_string(schema.branch_name(branch), out);
                    out.push_str(": ");
                    self.value(schema, branch, out, deeper, budget)?;
                    out.push('}');
                }
            }
            Type::Named(index) => match schema.named(*index)? {
                Named::Record { fields } => {
                    out.push('{');
                    for (at, (name, of)) in fields.iter().enumerate() {
                        if at > 0 {
                            out.push_str(", ");
                        }
                        write_string(name, out);
                        out.push_str(": ");
                        self.value(schema, of, out, deeper, budget)?;
                    }
                    out.push('}');
                }
                Named::Enum { symbols } => {
                    let index = self.length()?;
                    write_string(symbols.get(index).ok_or("an enum names a symbol it does not have")?, out);
                }
                Named::Fixed { size } => push_bytes(self.take(*size)?, out),
            },
        }
        Ok(())
    }
}

fn push_special(number: f64, out: &mut String) {
    out.push_str(if number.is_nan() {
        "\"NaN\""
    } else if number > 0.0 {
        "\"Infinity\""
    } else {
        "\"-Infinity\""
    });
}

/// Bytes as a string whose characters are them.
fn push_bytes(bytes: &[u8], out: &mut String) {
    let text: String = bytes.iter().map(|b| char::from(*b)).collect();
    write_string(&text, out);
}

pub(crate) fn put_long(number: i64, out: &mut Vec<u8>) {
    let mut rest = ((number << 1) ^ (number >> 63)) as u64;
    while rest >= 0x80 {
        out.push((rest & 0x7f) as u8 | 0x80);
        rest >>= 7;
    }
    out.push(rest as u8);
}

pub(crate) fn put_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    // (A length in memory is below `i64::MAX`.)
    put_long(i64::try_from(bytes.len()).unwrap_or(i64::MAX), out);
    out.extend_from_slice(bytes);
}

/// The bytes a string of bytes stands for.
pub(crate) fn bytes_of(value: &Value) -> Result<Vec<u8>, String> {
    let Data::String(text) = &value.data else { return Err("a string of bytes is expected".to_owned()) };
    text.chars().map(|c| u8::try_from(c).map_err(|_| format!("{c:?} is not a byte (bytes are the characters U+0000 to U+00FF)"))).collect()
}

fn float_of<F: std::str::FromStr + Copy + Into<f64>>(value: &Value, specials: [F; 3]) -> Result<F, String> {
    let [nan, up, down] = specials;
    match &value.data {
        Data::Number(text) => text.parse::<F>().ok().filter(|n| (*n).into().is_finite()).ok_or_else(|| format!("{text} is out of range")),
        Data::String(text) if text == "NaN" => Ok(nan),
        Data::String(text) if text == "Infinity" => Ok(up),
        Data::String(text) if text == "-Infinity" => Ok(down),
        _ => Err("a number is expected".to_owned()),
    }
}

/// The member of a record's field: at its own place in a record written in order.
fn member<'a>(members: &'a [Member], at: usize, name: &str) -> Option<&'a Member> {
    members.get(at).filter(|m| m.key == name).or_else(|| members.iter().find(|m| m.key == name))
}

/// Append `value`, which has to be of type `of`, to `out`.
pub(crate) fn encode(schema: &Schema, of: &Type, value: &Value, out: &mut Vec<u8>, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("a value nests too deeply".to_owned());
    }
    let deeper = depth.saturating_add(1);
    let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    match (of, &value.data) {
        (Type::Null, Data::Null) => {}
        (Type::Boolean, Data::Bool(b)) => out.push(u8::from(*b)),
        (Type::Int, Data::Number(n)) => put_long(i64::from(n.parse::<i32>().map_err(|_| format!("{n} is not an int"))?), out),
        (Type::Long, Data::Number(n)) => put_long(n.parse::<i64>().map_err(|_| format!("{n} is not a long"))?, out),
        (Type::Float, _) => out.extend_from_slice(&float_of(value, [f32::NAN, f32::INFINITY, f32::NEG_INFINITY])?.to_le_bytes()),
        (Type::Double, _) => out.extend_from_slice(&float_of(value, [f64::NAN, f64::INFINITY, f64::NEG_INFINITY])?.to_le_bytes()),
        (Type::Bytes, _) => put_bytes(&bytes_of(value)?, out),
        (Type::String, Data::String(s)) => put_bytes(s.as_bytes(), out),
        (Type::Array(item), Data::Array(items)) => {
            if !items.is_empty() {
                put_long(count(items.len()), out);
                for (at, value) in items.iter().enumerate() {
                    encode(schema, item, value, out, deeper).map_err(|e| format!("item {}: {e}", at.saturating_add(1)))?;
                }
            }
            put_long(0, out);
        }
        (Type::Map(item), Data::Object(members)) => {
            if !members.is_empty() {
                put_long(count(members.len()), out);
                let mut seen = std::collections::HashSet::new();
                for member in members {
                    if !seen.insert(member.key.as_str()) {
                        return Err(format!("the key {} is there twice", member.key));
                    }
                    put_bytes(member.key.as_bytes(), out);
                    encode(schema, item, &member.value, out, deeper).map_err(|e| format!("{}: {e}", member.key))?;
                }
            }
            put_long(0, out);
        }
        (Type::Union(branches), data) => {
            let (name, inner) = match data {
                Data::Null => ("null", value),
                Data::Object(members) => match members.as_slice() {
                    [one] => (one.key.as_str(), &one.value),
                    _ => return Err("a union value is null or {\"type\": value}".to_owned()),
                },
                _ => return Err("a union value is null or {\"type\": value}".to_owned()),
            };
            let (at, branch) =
                branches.iter().enumerate().find(|(_, b)| schema.branch_name(b) == name).ok_or_else(|| format!("the union has no branch {name}"))?;
            put_long(count(at), out);
            encode(schema, branch, inner, out, deeper)?;
        }
        (Type::Named(index), data) => match (schema.named(*index)?, data) {
            (Named::Record { fields }, Data::Object(members)) => {
                for (at, (name, of)) in fields.iter().enumerate() {
                    let member = member(members, at, name).ok_or_else(|| format!("the field {name} is missing"))?;
                    encode(schema, of, &member.value, out, deeper).map_err(|e| format!("{name}: {e}"))?;
                }
                // (Every field was found, so a member more is one the record does not have, or one twice.)
                if members.len() != fields.len() {
                    let known: std::collections::HashSet<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
                    let extra = members.iter().find(|m| !known.contains(m.key.as_str()));
                    return Err(extra.map_or_else(|| "a field is there twice".to_owned(), |m| format!("the record has no field {}", m.key)));
                }
            }
            (Named::Enum { symbols }, Data::String(symbol)) => {
                let at = symbols.iter().position(|s| s == symbol).ok_or_else(|| format!("{symbol} is not a symbol of the enum"))?;
                put_long(count(at), out);
            }
            (Named::Fixed { size }, _) => {
                let bytes = bytes_of(value)?;
                if bytes.len() != *size {
                    return Err(format!("{size} bytes are expected, not {}", bytes.len()));
                }
                out.extend_from_slice(&bytes);
            }
            (Named::Record { .. }, _) => return Err("an object is expected".to_owned()),
            (Named::Enum { .. }, _) => return Err("a symbol (a string) is expected".to_owned()),
        },
        (Type::Null, _) => return Err("null is expected".to_owned()),
        (Type::Boolean, _) => return Err("true or false is expected".to_owned()),
        (Type::Int | Type::Long, _) => return Err("a whole number is expected".to_owned()),
        (Type::String, _) => return Err("a string is expected".to_owned()),
        (Type::Array(_), _) => return Err("an array is expected".to_owned()),
        (Type::Map(_), _) => return Err("an object is expected".to_owned()),
    }
    Ok(())
}
