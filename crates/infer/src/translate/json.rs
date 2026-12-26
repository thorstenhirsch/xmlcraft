//! The JSON a translation writes: built as values that keep the order of their members.

use xmlcraft_json_syntax::{Data, Member, Value};

fn value(data: Data) -> Value {
    Value { span: 0..0, data }
}

pub(super) fn string(text: &str) -> Value {
    value(Data::String(text.to_owned()))
}

/// `text` has to be a number as JSON writes it.
pub(super) fn number(text: &str) -> Value {
    value(Data::Number(text.to_owned()))
}

pub(super) fn boolean(is: bool) -> Value {
    value(Data::Bool(is))
}

pub(super) fn array(items: Vec<Value>) -> Value {
    value(Data::Array(items))
}

pub(super) fn object(members: Vec<Member>) -> Value {
    value(Data::Object(members))
}

pub(super) fn member(key: &str, value: Value) -> Member {
    Member { key: key.to_owned(), key_span: 0..0, value }
}

fn quoted(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// (The values are built here: how deep they go is bounded by what builds them.)
fn put(value: &Value, depth: usize, out: &mut String) {
    let line = |depth: usize, out: &mut String| {
        out.push('\n');
        (0..depth).for_each(|_| out.push_str("  "));
    };
    match &value.data {
        Data::Null => out.push_str("null"),
        Data::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Data::Number(n) => out.push_str(n),
        Data::String(s) => quoted(s, out),
        Data::Array(items) if items.is_empty() => out.push_str("[]"),
        Data::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                line(depth + 1, out);
                put(item, depth + 1, out);
            }
            line(depth, out);
            out.push(']');
        }
        Data::Object(members) if members.is_empty() => out.push_str("{}"),
        Data::Object(members) => {
            out.push('{');
            for (i, m) in members.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                line(depth + 1, out);
                quoted(&m.key, out);
                out.push_str(": ");
                put(&m.value, depth + 1, out);
            }
            line(depth, out);
            out.push('}');
        }
    }
}

/// `value` as text, two spaces to a level, with a line break at the end.
pub(super) fn write(value: &Value) -> String {
    let mut out = String::new();
    put(value, 0, &mut out);
    out.push('\n');
    out
}
