//! Writing a value tree as JSON or YAML text.

use xmlcraft_json_syntax::{Data, Value};

use crate::{ConvertError, MAX_INDENT, error};

fn quote(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// JSON text. `indent` is the spaces for each level, or none for one compact line. A number JSON cannot hold (`NaN`, `Infinity`) is an
/// error; a JSON5 number such as `+1` or `0x10` is written the way JSON writes it.
pub fn json_text(value: &Value, indent: Option<usize>, warnings: &mut Vec<String>) -> Result<String, ConvertError> {
    json_text_with(value, indent, warnings, false)
}

/// [`json_text`] that keeps every member of an object whose name is repeated (BSON documents may have such, and Extended JSON keeps
/// them) instead of writing only the last.
pub(crate) fn json_text_all(value: &Value, indent: Option<usize>, warnings: &mut Vec<String>) -> Result<String, ConvertError> {
    json_text_with(value, indent, warnings, true)
}

fn json_text_with(value: &Value, indent: Option<usize>, warnings: &mut Vec<String>, keep_repeats: bool) -> Result<String, ConvertError> {
    let indent = indent.map(|n| n.min(MAX_INDENT));
    let mut out = String::new();
    json(value, indent, 0, &mut out, warnings, keep_repeats)?;
    if indent.is_some() {
        out.push('\n');
    }
    Ok(out)
}

/// A number as JSON writes it, or none for `NaN`, the infinities and what is not a number. What JSON5 and YAML allow beyond JSON is
/// written the JSON way: no `+`, `.5` as `0.5`, `5.` as `5`, no leading zeros, hexadecimal in decimal. The digits are never rounded: a
/// number too large for a double stays as it is.
pub(crate) fn json_number(text: &str) -> Option<String> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let sign = if negative { "-" } else { "" };
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        return u128::from_str_radix(hex, 16).ok().map(|v| format!("{sign}{v}"));
    }
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(at) => (body.get(..at)?, Some(body.get(at + 1..)?)),
        None => (body, None),
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let (int, frac) = mantissa.split_once('.').map_or((mantissa, None), |(i, f)| (i, Some(f)));
    if !digits(int) || !frac.is_none_or(digits) || (int.is_empty() && frac.is_none_or(str::is_empty)) {
        return None;
    }
    let exponent = match exponent {
        None => String::new(),
        Some(e) => {
            let (esign, edigits) = match e.strip_prefix('-') {
                Some(rest) => ("-", rest),
                None => ("", e.strip_prefix('+').unwrap_or(e)),
            };
            if edigits.is_empty() || !digits(edigits) {
                return None;
            }
            format!("e{esign}{edigits}")
        }
    };
    let int = int.trim_start_matches('0');
    let int = if int.is_empty() { "0" } else { int };
    let frac = frac.filter(|f| !f.is_empty()).map(|f| format!(".{f}")).unwrap_or_default();
    Some(format!("{sign}{int}{frac}{exponent}"))
}

fn json(
    value: &Value,
    indent: Option<usize>,
    level: usize,
    out: &mut String,
    warnings: &mut Vec<String>,
    keep_repeats: bool,
) -> Result<(), ConvertError> {
    let pad = |n: usize| " ".repeat(indent.unwrap_or(0).saturating_mul(n));
    match &value.data {
        Data::Null => out.push_str("null"),
        Data::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Data::Number(n) => match json_number(n) {
            Some(text) => out.push_str(&text),
            None => return Err(error(None, format!("{n} is a number JSON cannot hold"))),
        },
        Data::String(s) => quote(s, out),
        Data::Array(items) if items.is_empty() => out.push_str("[]"),
        Data::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if indent.is_some() {
                    out.push('\n');
                    out.push_str(&pad(level + 1));
                }
                json(item, indent, level + 1, out, warnings, keep_repeats)?;
            }
            if indent.is_some() {
                out.push('\n');
                out.push_str(&pad(level));
            }
            out.push(']');
        }
        Data::Object(members) if members.is_empty() => out.push_str("{}"),
        Data::Object(members) => {
            out.push('{');
            let last = last_indexes(members);
            let mut first = true;
            for (i, m) in members.iter().enumerate() {
                if !keep_repeats && last.get(m.key.as_str()) != Some(&i) {
                    note_repeat(&m.key, warnings);
                    continue;
                }
                if !first {
                    out.push(',');
                }
                first = false;
                if indent.is_some() {
                    out.push('\n');
                    out.push_str(&pad(level + 1));
                }
                quote(&m.key, out);
                out.push_str(if indent.is_some() { ": " } else { ":" });
                json(&m.value, indent, level + 1, out, warnings, keep_repeats)?;
            }
            if indent.is_some() {
                out.push('\n');
                out.push_str(&pad(level));
            }
            out.push('}');
        }
    }
    Ok(())
}

/// YAML text (block style, two spaces). Strings are written plain when they read back as the same string, else in double quotes.
pub fn yaml_text(value: &Value, warnings: &mut Vec<String>) -> String {
    let mut out = String::new();
    match &value.data {
        Data::Array(items) if !items.is_empty() => seq(items, 0, &mut out, warnings),
        Data::Object(members) if !members.is_empty() => map(members, 0, &mut out, warnings),
        _ => {
            out.push_str(&scalar(value));
            out.push('\n');
        }
    }
    out
}

/// Whether a string is written plain in YAML and reads back as the same string.
fn plain_ok(s: &str) -> bool {
    if s.is_empty() || s != s.trim() || s.contains(['\n', '\r', '\t']) || s.chars().any(char::is_control) {
        return false;
    }
    let first = s.chars().next().unwrap_or(' ');
    if "-?:,[]{}#&*!|>'\"%@`".contains(first) && !(matches!(first, '-' | '?' | ':') && s.chars().nth(1).is_some_and(|c| !c.is_whitespace())) {
        return false;
    }
    // A document marker (`--- x`, `...`) at the start of a line is not text.
    let marker = ["---", "..."].iter().any(|m| s.strip_prefix(m).is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t'])));
    if marker || s.contains(": ") || s.contains(" #") || s.ends_with(':') || s == "-" {
        return false;
    }
    // Anything the reader would make something else of (null, booleans, numbers) or the older spellings others read.
    let lower = s.to_ascii_lowercase();
    if matches!(lower.as_str(), "yes" | "no" | "on" | "off" | "y" | "n" | "~" | "null" | "true" | "false" | ".nan" | ".inf" | "-.inf" | "+.inf") {
        return false;
    }
    xmlcraft_yaml_syntax::plain_data(s).is_none_or(|d| matches!(d, Data::String(_)))
        && !s.starts_with("0x")
        && !s.starts_with("0o")
        && !looks_numeric(s)
}

fn looks_numeric(s: &str) -> bool {
    s.parse::<f64>().is_ok()
        || s.trim_start_matches(['+', '-']).chars().all(|c| c.is_ascii_digit() || c == '_' || c == '.') && s.chars().any(|c| c.is_ascii_digit())
}

fn key(k: &str) -> String {
    if plain_ok(k) {
        k.to_owned()
    } else {
        let mut out = String::new();
        quote(k, &mut out);
        out
    }
}

fn scalar(value: &Value) -> String {
    match &value.data {
        Data::Null => "null".to_owned(),
        Data::Bool(b) => b.to_string(),
        Data::Number(n) => match n.as_str() {
            "Infinity" | "+Infinity" => ".inf".to_owned(),
            "-Infinity" => "-.inf".to_owned(),
            "NaN" | "+NaN" | "-NaN" => ".nan".to_owned(),
            other => json_number(other).unwrap_or_else(|| other.to_owned()),
        },
        Data::String(s) if plain_ok(s) => s.clone(),
        Data::String(s) => {
            let mut out = String::new();
            quote(s, &mut out);
            out
        }
        Data::Array(_) => "[]".to_owned(),
        Data::Object(_) => "{}".to_owned(),
    }
}

/// Where each name of an object is used last: the member that counts, as JSON readers in common use have it.
fn last_indexes(members: &[xmlcraft_json_syntax::Member]) -> std::collections::HashMap<&str, usize> {
    members.iter().enumerate().map(|(i, m)| (m.key.as_str(), i)).collect()
}

fn note_repeat(key: &str, warnings: &mut Vec<String>) {
    let note = format!("the name '{key}' was used more than once in an object; only the last is written");
    if !warnings.contains(&note) {
        warnings.push(note);
    }
}

fn is_container(v: &Value) -> bool {
    matches!(&v.data, Data::Array(a) if !a.is_empty()) || matches!(&v.data, Data::Object(o) if !o.is_empty())
}

fn map(members: &[xmlcraft_json_syntax::Member], level: usize, out: &mut String, warnings: &mut Vec<String>) {
    let pad = "  ".repeat(level);
    let last = last_indexes(members);
    for (i, m) in members.iter().enumerate() {
        if last.get(m.key.as_str()) != Some(&i) {
            note_repeat(&m.key, warnings);
            continue;
        }
        out.push_str(&pad);
        out.push_str(&key(&m.key));
        out.push(':');
        entry(&m.value, level, out, warnings, false);
    }
}

fn seq(items: &[Value], level: usize, out: &mut String, warnings: &mut Vec<String>) {
    let pad = "  ".repeat(level);
    for item in items {
        out.push_str(&pad);
        out.push('-');
        entry(item, level, out, warnings, true);
    }
}

/// What follows `key:` or `-`: a scalar on the same line, or a block on the lines below (for a list entry that is a mapping, its first
/// member on the line of the dash).
fn entry(value: &Value, level: usize, out: &mut String, warnings: &mut Vec<String>, in_list: bool) {
    if !is_container(value) {
        out.push(' ');
        out.push_str(&scalar(value));
        out.push('\n');
        return;
    }
    match &value.data {
        Data::Object(members) if in_list => {
            // `- a: 1` and the rest of the members aligned under `a`.
            let mut inner = String::new();
            map(members, level + 1, &mut inner, warnings);
            let trimmed = inner.get("  ".len() * (level + 1)..).unwrap_or(&inner);
            out.push(' ');
            out.push_str(trimmed);
        }
        Data::Object(members) => {
            out.push('\n');
            map(members, level + 1, out, warnings);
        }
        Data::Array(items) if in_list => {
            let mut inner = String::new();
            seq(items, level + 1, &mut inner, warnings);
            let trimmed = inner.get("  ".len() * (level + 1)..).unwrap_or(&inner);
            out.push(' ');
            out.push_str(trimmed);
        }
        Data::Array(items) => {
            out.push('\n');
            seq(items, level + 1, out, warnings);
        }
        _ => {}
    }
}
