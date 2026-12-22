// XmlCraft patch: the run-time support of `xsl:analyze-string` and `regex-group()` (XSLT 3.0 §17). The compiler calls these: the
// input is cut into matching and non-matching substrings, the instruction runs its content once for each, and `regex-group()`
// reads the groups of the one it is at.

use ibig::IBig;
use xee_xpath_macros::xpath_fn;
use xmlcraft_pattern::{Analyzed, MatchPart};

use crate::error;
use crate::function::StaticFunctionDescription;
use crate::interpreter::Interpreter;
use crate::sequence;
use crate::wrap_xpath_fn;
use crate::xpath_regex::Compiled;

/// The most `xsl:analyze-string` instructions inside one another.
const MAX_ANALYSES: usize = 10_000;

struct Substring {
    text: String,
    matching: bool,
    /// By number; the whole match is 0. Empty for a non-matching substring.
    groups: Vec<String>,
}

/// One `xsl:analyze-string` being run.
pub(crate) struct Analysis {
    substrings: Vec<Substring>,
    current: usize,
}

/// The text of the parts, and of each group among them by its number.
fn gather(parts: &[MatchPart], groups: &mut Vec<String>) -> String {
    let mut text = String::new();
    for part in parts {
        match part {
            MatchPart::Text(t) => text.push_str(t),
            MatchPart::Group { number, parts } => {
                let inner = gather(parts, groups);
                text.push_str(&inner);
                let number = usize::try_from(*number).unwrap_or(usize::MAX);
                // (A pattern has far fewer groups; a number past this is not one of them.)
                if number < 10_000 {
                    if groups.len() <= number {
                        groups.resize(number.saturating_add(1), String::new());
                    }
                    if let Some(slot) = groups.get_mut(number) {
                        *slot = inner;
                    }
                }
            }
        }
    }
    text
}

#[xpath_fn("fn:xmlcraft-xslt-analyze($input as xs:string?, $regex as xs:string, $flags as xs:string) as xs:string*")]
fn xmlcraft_xslt_analyze(interpreter: &mut Interpreter, input: Option<&str>, regex: &str, flags: &str) -> error::Result<sequence::Sequence> {
    if interpreter.xslt.analyses.len() >= MAX_ANALYSES {
        return Err(error::Error::StackOverflow);
    }
    let input = input.unwrap_or_default();
    let mut substrings = Vec::new();
    for entry in Compiled::new(regex, flags)?.analyze(input)? {
        let substring = match entry {
            Analyzed::NonMatch(text) => Substring { text, matching: false, groups: Vec::new() },
            Analyzed::Match(parts) => {
                let mut groups = vec![String::new()];
                let text = gather(&parts, &mut groups);
                if let Some(whole) = groups.first_mut() {
                    whole.clone_from(&text);
                }
                Substring { text, matching: true, groups }
            }
        };
        crate::limits::built(1, substring.text.len())?;
        substrings.push(substring);
    }
    let texts: Vec<sequence::Item> = substrings.iter().map(|s| sequence::Item::from(s.text.clone())).collect();
    interpreter.xslt.analyses.push(Analysis { substrings, current: 0 });
    Ok(texts.into())
}

// The substring the content is run for now is the one at `$position`.
#[xpath_fn("fn:xmlcraft-xslt-analyze-enter($position as xs:integer) as item()*")]
fn xmlcraft_xslt_analyze_enter(interpreter: &mut Interpreter, position: IBig) -> error::Result<sequence::Sequence> {
    let position = usize::try_from(&position).map_err(|_| error::Error::XPTY0004)?;
    let analysis = interpreter.xslt.analyses.last_mut().ok_or(error::Error::XPTY0004)?;
    analysis.current = position.checked_sub(1).ok_or(error::Error::XPTY0004)?;
    Ok(sequence::Sequence::default())
}

fn current<'a>(interpreter: &'a Interpreter<'_>) -> Option<&'a Substring> {
    let analysis = interpreter.xslt.analyses.last()?;
    analysis.substrings.get(analysis.current)
}

#[xpath_fn("fn:xmlcraft-xslt-analyze-matching() as xs:boolean")]
fn xmlcraft_xslt_analyze_matching(interpreter: &mut Interpreter) -> bool {
    current(interpreter).is_some_and(|s| s.matching)
}

#[xpath_fn("fn:xmlcraft-xslt-analyze-end() as item()*")]
fn xmlcraft_xslt_analyze_end(interpreter: &mut Interpreter) -> sequence::Sequence {
    interpreter.xslt.analyses.pop();
    sequence::Sequence::default()
}

// `regex-group()`: the empty string outside a matching substring and for a group there is not.
#[xpath_fn("fn:xmlcraft-xslt-regex-group($group as xs:integer) as xs:string")]
fn xmlcraft_xslt_regex_group(interpreter: &mut Interpreter, group: IBig) -> String {
    let group = usize::try_from(&group).ok();
    group.and_then(|g| current(interpreter).and_then(|s| s.groups.get(g))).cloned().unwrap_or_default()
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![
        wrap_xpath_fn!(xmlcraft_xslt_analyze),
        wrap_xpath_fn!(xmlcraft_xslt_analyze_enter),
        wrap_xpath_fn!(xmlcraft_xslt_analyze_matching),
        wrap_xpath_fn!(xmlcraft_xslt_analyze_end),
        wrap_xpath_fn!(xmlcraft_xslt_regex_group),
    ]
}
