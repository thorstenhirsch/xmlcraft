//! Taking what was asked for out of an answer: models put prose and code fences around it.

use serde_json::Value;

/// The most places a JSON value is looked for.
const MAX_STARTS: usize = 64;

/// A fenced block of an answer: what the fence says it is, and its content.
struct Block<'a> {
    language: &'a str,
    content: &'a str,
}

/// The fenced blocks of `text`. A fence that is never closed holds the rest.
fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    let mut open: Option<(&str, usize, usize)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
        match open {
            None if ticks >= 3 => {
                let language = trimmed.get(ticks..).unwrap_or_default().split_whitespace().next().unwrap_or_default();
                open = Some((language, at + line.len(), ticks));
            }
            // A fence is closed by at least as many backticks and nothing else.
            Some((language, start, length)) if ticks >= length && ticks == trimmed.len() => {
                out.push(Block { language, content: text.get(start..at).unwrap_or_default() });
                open = None;
            }
            _ => {}
        }
        at += line.len();
    }
    if let Some((language, start, _)) = open {
        out.push(Block { language, content: text.get(start..).unwrap_or_default() });
    }
    out
}

/// The program or document an answer holds: its first fenced block of one of `languages`, else its first block, else all of it.
pub fn code(text: &str, languages: &[&str]) -> String {
    let blocks = blocks(text);
    let found =
        blocks.iter().find(|b| languages.iter().any(|l| l.eq_ignore_ascii_case(b.language))).or_else(|| blocks.first()).map_or(text, |b| b.content);
    found.trim().to_owned()
}

/// The JSON value an answer holds: the whole answer, a fenced block of it, or the first object or list in its prose.
pub fn json(text: &str) -> Option<Value> {
    let whole = serde_json::from_str::<Value>(text.trim()).ok().filter(|v| v.is_object() || v.is_array());
    whole.or_else(|| blocks(text).iter().find_map(|b| serde_json::from_str::<Value>(b.content.trim()).ok())).or_else(|| {
        text.match_indices(['{', '['])
            .take(MAX_STARTS)
            .find_map(|(at, _)| serde_json::Deserializer::from_str(text.get(at..)?).into_iter::<Value>().next()?.ok())
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    #[test]
    fn the_program_is_taken_out_of_its_fences() {
        let answer = "Here it is:\n\n```text\nnot this\n```\n```XSLT\n<a/>\n```\nDone.";
        assert_eq!(code(answer, &["xslt", "xml"]), "<a/>");
        assert_eq!(code(answer, &["xquery"]), "not this");
        assert_eq!(code("  <a/>\n", &["xml"]), "<a/>");
        assert_eq!(code("```\nfor $x in 1 return $x", &[]), "for $x in 1 return $x", "an unclosed fence");
        assert_eq!(code("````md\n```\ninner\n```\n````", &[]), "```\ninner\n```");
    }

    #[test]
    fn the_value_is_found_among_the_words() {
        assert_eq!(json("{\"a\":1}"), Some(json!({"a": 1})));
        assert_eq!(json("Sure!\n```json\n[1, 2]\n```"), Some(json!([1, 2])));
        assert_eq!(json("The answer is {\"a\":\"}\"} as asked."), Some(json!({"a": "}"})));
        assert_eq!(json("set {x} then {\"ok\":true}"), Some(json!({"ok": true})));
        assert_eq!(json("none here"), None);
        assert_eq!(json("42"), None, "a bare number is not what was asked for");
        assert_eq!(json(&"[".repeat(100_000)), None);
    }

    proptest! {
        #[test]
        fn any_answer_is_read_without_a_panic(text in "(```|`|\\{|\\}|\\[|\\]|\"|\\\\|\n|[a-z ]|é){0,60}") {
            let _ = code(&text, &["json"]);
            let _ = json(&text);
        }
    }
}
