//! The XPath regular expressions of this crate against `regexml` (the backtracking engine of the XPath engine, used here as a black-box
//! oracle): the same patterns, flags and inputs must give the same answers from `matches`, `replace`, `tokenize` and `analyze-string`,
//! and the same error codes. The differences that remain are listed in `KNOWN`, each with the reason this crate's answer is the one of
//! the specification (XPath and XQuery Functions and Operators 3.1, §5.6).

use regexml::{AnalyzeEntry, MatchEntry, Regex};
use xmlcraft_pattern::{Analyzed, ErrorKind, MatchPart, XPathRegex, XPathRegexError};

/// Patterns read with every flag combination in `FLAGS`.
const PATTERNS: &[&str] = &[
    // Plain.
    "a",
    "abc",
    "a|b",
    "abc|abd",
    "a|",
    "|",
    "",
    "x\\.y",
    "\\n",
    "\\t",
    "\\r",
    "\\$",
    "\\^",
    "\\\\",
    "\\|\\.\\?\\*\\+\\(\\)\\{\\}\\-\\[\\]",
    // Anchors.
    "^a",
    "a$",
    "^$",
    "^",
    "$",
    "^abc$",
    "^.*$",
    "b$",
    "^b",
    "^\\w+$",
    "(^a|b$)",
    "a^",
    "$a",
    // The dot.
    ".",
    ".*",
    ".+",
    "a.c",
    "a.b",
    "[.]",
    // Quantifiers, greedy and reluctant.
    "a*",
    "a+",
    "a?",
    "a{2}",
    "a{2,}",
    "a{2,3}",
    "a{0}",
    "a{0,1}",
    "a*?",
    "a+?",
    "a??",
    "a{2,3}?",
    "a{2,}?",
    ".+?b",
    ".*?b",
    "(.*?),(.*)",
    "x*y*z*",
    "(ab)*",
    "(ab)+?c",
    // Groups.
    "()",
    "(a|)",
    "(a)(b)?",
    "(a|b)+",
    "((a)|b)+",
    "(?:ab)+",
    "(a)(?:b)(c)",
    "((a)(b))",
    "(a(b(c)))",
    "(a)|(b)",
    "(ab|a)(bc|c)",
    "(a*)(b*)",
    "(a?)b",
    "(x)?y",
    "((x)|(y))+",
    "(?:(a)|(b))+",
    "(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)",
    "(\\d+)-(\\d+)",
    "(\\w+)\\s(\\w+)",
    // Nested repetition (short inputs only: the oracle backtracks).
    "(a*)*",
    "(a+)+",
    "^(a+)+$",
    "(\\w+\\s?)*",
    "(a|a)*",
    // Classes.
    "[abc]",
    "[^abc]",
    "[a-z]",
    "[a-z]+",
    "[A-Za-z0-9]+",
    "[a-z-[aeiou]]+",
    "[^a-z-[x]]",
    "[a-z-[b-y-[m]]]",
    "[\\d]",
    "[\\-a]",
    "[a-]",
    "[-a]",
    "[*+?]",
    "[\\^a]",
    "[a^]",
    "[\\s\\S]",
    "[\\p{Lu}\\d]+",
    "[\\p{L}-[\\p{Lu}]]+",
    "[ab]{2,}",
    "[$]",
    "[\\$]",
    "[\\]]",
    "[\\[]",
    // Escapes for sets.
    "\\d+",
    "\\D+",
    "\\w+",
    "\\W",
    "\\s+",
    "\\S+",
    "\\i\\c*",
    "\\I",
    "\\C",
    "\\p{Lu}",
    "\\P{Lu}",
    "\\p{L}+",
    "\\p{Ll}",
    "\\p{Nd}{3}",
    "\\p{P}",
    "\\p{IsBasicLatin}+",
    "\\p{IsGreek}",
    "\\p{IsGreekandCoptic}",
    "\\p{IsLatin-1Supplement}",
    "\\P{IsBasicLatin}",
    // Patterns of the kind the e-invoice rules use.
    "^[0-9]{4}-[0-9]{2}-[0-9]{2}$",
    "^[A-Z]{2}[0-9]{2}[A-Z0-9]{1,30}$",
    "^[0-9]+(\\.[0-9]{1,2})?$",
    "^\\s*$",
    "^[^@]+@[^@]+$",
    "(\\p{L}|\\p{N})+",
    // Letters with interesting case variants (for the `i` flag).
    "k",
    "K",
    "\u{212A}",
    "s",
    "\u{17F}",
    "\u{DF}",
    "\u{3C3}",
    "\u{3A3}",
    "\u{3C2}",
    "\u{1C5}",
    "i",
    "\u{130}",
    "\u{131}",
    "[A-Z]+",
    "[^Q]",
    "[A-Z-[IO]]+",
    "[k]",
    "[^k]",
    // White space (for the `x` flag).
    "a b c",
    "[a b]+",
    "a\\ b",
    "a\tb\nc",
    "\\p{ Lu }",
    "a{2, 3}",
    // Invalid.
    "(",
    ")",
    "[",
    "]",
    "a**",
    "*a",
    "+",
    "a{3,2}",
    "a{,3}",
    "{",
    "}",
    "a{1",
    "\\",
    "\\q",
    "\\0",
    "\\p{Foo}",
    "\\p{IsFoo}",
    "\\pL",
    "[]",
    "[^]",
    "[z-a]",
    "[a-[b]c]",
    "[a-\\d]",
    "(?=a)",
    "(?!a)",
    "(?<x>a)",
    "(?i)a",
    "\\b",
    "\\x41",
    "\\u0041",
    "[a-z-a]",
    "a{2}{3}",
    "a*+",
    "[[a]]",
    "a]",
];

const FLAGS: &[&str] = &["", "i", "s", "m", "x", "q", "iq", "ms", "six", "ix", "smix"];

/// Inputs every pattern is run on (short: the oracle backtracks).
const INPUTS: &[&str] = &[
    "",
    "a",
    "b",
    "ab",
    "abc",
    "aaa",
    "aab",
    "aaaaaaaaaab",
    "aaaaaaaaaa!",
    "ba",
    "xyz",
    "x.y",
    "x.y$z^",
    "ab\ncd\n",
    "a\nb",
    "\n",
    "\r\n",
    "a\r\nb",
    "Hello World 123",
    "AbC aBc ABC",
    "KkK\u{212A}",
    "s S \u{17F} \u{DF} SS",
    "\u{3A3}\u{3C3}\u{3C2}",
    "\u{1C4}\u{1C5}\u{1C6}",
    "i I \u{130} \u{131}",
    "Q q",
    "12-34",
    "2026-12-18",
    "DE89370400440532013000",
    "12.50",
    "  \t ",
    "a@b",
    "foo bar,baz",
    "a b c",
    "a b",
    "a\u{1D11E}b",
    "\u{E9}t\u{E9}",
    "\u{3B1}\u{3B2}\u{3B3}",
    "*+?$^[]-",
    "abcdefghijk",
    "x y yx",
    "aXbXc",
];

const REPLACEMENTS: &[&str] = &["#", "[$0]", "$1", "$2$1", "\\$", "$10", "x\\\\y", "$", "\\n"];

/// Differences from the oracle where this crate follows the specification: (pattern, flags, operation, input), where flags `i*` stand
/// for any flags with `i` and `*` for any operation or input.
const KNOWN: &[(&str, &str, &str, &str)] = &[
    // XSD 1.1 Part 2, G.4.2.2 (which F&O 3.1 §5.6.1 builds on): a `-` in a class is a range, or the first or last character, or
    // starts a subtraction; `a-z-a` is none of these. The oracle reads it as `[a-z]` and `-a`.
    ("[a-z-a]", "*", "compile", "*"),
    // With `i` the characters of a class stand for their case variants (F&O 3.1 §5.6.1.1), the `a` of `[a-]` too; the oracle leaves
    // the class as it is when it ends with `-`.
    ("[a-]", "i*", "*", "*"),
];

/// Characters whose case variants under F&O 3.1 §5.6.1.1 (`lower-case(c1) = lower-case(c2)` or `upper-case(c1) = upper-case(c2)`,
/// with the full default case mappings) differ from the oracle's: `\u{131}` (dotless i) and `\u{17F}` (long s) are case variants
/// of `i` and `s` (their upper case is `I`, `S`), `\u{3C2}` (final sigma) of `\u{3C3}`, and `\u{130}` (I with a dot) is a case
/// variant of nothing (its lower case is two characters). The oracle pairs them the other way round.
const CASE_VARIANTS_OF_THE_SPECIFICATION: &[char] = &['\u{131}', '\u{130}', '\u{17F}', '\u{3C2}'];

fn code_of_oracle(e: &regexml::Error) -> &'static str {
    match e {
        regexml::Error::InvalidFlags(_) => "FORX0001",
        regexml::Error::Syntax(_) | regexml::Error::Internal => "FORX0002",
        regexml::Error::MatchesEmptyString => "FORX0003",
        regexml::Error::InvalidReplacementString(_) => "FORX0004",
    }
}

fn from_oracle_entries(entries: &[MatchEntry]) -> Vec<MatchPart> {
    entries
        .iter()
        .filter_map(|e| match e {
            MatchEntry::String(s) if s.is_empty() => None,
            MatchEntry::String(s) => Some(MatchPart::Text(s.clone())),
            MatchEntry::Group { nr, value } => {
                Some(MatchPart::Group { number: u32::try_from(*nr).unwrap_or(u32::MAX), parts: from_oracle_entries(value) })
            }
        })
        .collect()
}

fn from_oracle(entries: impl IntoIterator<Item = AnalyzeEntry>) -> Vec<Analyzed> {
    entries
        .into_iter()
        .filter_map(|e| match e {
            AnalyzeEntry::Match(parts) => Some(Analyzed::Match(from_oracle_entries(&parts))),
            AnalyzeEntry::NonMatch(s) if s.is_empty() => None,
            AnalyzeEntry::NonMatch(s) => Some(Analyzed::NonMatch(s)),
        })
        .collect()
}

fn known(pattern: &str, flags: &str, op: &str, input: &str) -> bool {
    let case_variants = flags.contains('i') && pattern.chars().chain(input.chars()).any(|c| CASE_VARIANTS_OF_THE_SPECIFICATION.contains(&c));
    case_variants
        || KNOWN.iter().any(|(p, f, o, i)| {
            *p == pattern
                && (*f == "*" || *f == flags || (*f == "i*" && flags.contains('i')))
                && (*o == "*" || *o == op)
                && (*i == "*" || *i == input)
        })
}

fn ours<T>(r: Result<T, XPathRegexError>) -> Result<T, &'static str> {
    r.map_err(|e| e.code())
}

/// Run the oracle; `None` when it panics (it does on some inputs of `analyze-string`, which is one more reason not to run it).
fn theirs<T>(f: impl FnOnce() -> Result<T, regexml::Error>) -> Option<Result<T, &'static str>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok().map(|r| r.map_err(|e| code_of_oracle(&e)))
}

#[test]
fn translated_patterns_agree_with_the_backtracking_engine() {
    let mut differences = Vec::new();
    let mut compared = 0usize;
    let mut fallbacks = 0usize;
    let mut oracle_panics: Vec<String> = Vec::new();
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for pattern in PATTERNS {
        for flags in FLAGS {
            let mine = XPathRegex::new(pattern, flags);
            let oracle = Regex::xpath(pattern, flags);
            let (mine, oracle) = match (mine, oracle) {
                (Err(XPathRegexError::Pattern(e)), _) if e.kind == ErrorKind::BackReference => {
                    fallbacks += 1;
                    continue;
                }
                (Ok(m), Ok(o)) => (m, o),
                (Err(m), Err(o)) => {
                    if m.code() != code_of_oracle(&o) && !known(pattern, flags, "compile", "*") {
                        differences.push(format!("{pattern:?} {flags:?} compile: ours {} ({m}), oracle {o:?}", m.code()));
                    }
                    continue;
                }
                (Ok(_), Err(o)) => {
                    if !known(pattern, flags, "compile", "*") {
                        differences.push(format!("{pattern:?} {flags:?} compile: ours accepted, oracle {o:?}"));
                    }
                    continue;
                }
                (Err(m), Ok(_)) => {
                    if !known(pattern, flags, "compile", "*") {
                        differences.push(format!("{pattern:?} {flags:?} compile: ours {} ({m}), oracle accepted", m.code()));
                    }
                    continue;
                }
            };
            for input in INPUTS {
                compared += 1;
                let a = ours(mine.is_match(input));
                let b: Result<bool, &str> = Ok(oracle.is_match(input));
                if a != b && !known(pattern, flags, "matches", input) {
                    differences.push(format!("{pattern:?} {flags:?} matches {input:?}: ours {a:?}, oracle {b:?}"));
                }
                match theirs(|| oracle.tokenize(input).map(|t| t.collect::<Vec<_>>())) {
                    None => oracle_panics.push(format!("{pattern:?} {flags:?} tokenize {input:?}")),
                    Some(b) => {
                        let a = ours(mine.tokenize(input));
                        if a != b && !known(pattern, flags, "tokenize", input) {
                            differences.push(format!("{pattern:?} {flags:?} tokenize {input:?}: ours {a:?}, oracle {b:?}"));
                        }
                    }
                }
                match theirs(|| oracle.analyze(input).map(from_oracle)) {
                    None => oracle_panics.push(format!("{pattern:?} {flags:?} analyze {input:?}")),
                    Some(b) => {
                        let a = ours(mine.analyze(input));
                        if a != b && !known(pattern, flags, "analyze", input) {
                            differences.push(format!("{pattern:?} {flags:?} analyze {input:?}: ours {a:?}, oracle {b:?}"));
                        }
                    }
                }
                for replacement in REPLACEMENTS {
                    match theirs(|| oracle.replace_all(input, replacement).map(|s| s.to_string())) {
                        None => oracle_panics.push(format!("{pattern:?} {flags:?} replace {input:?} {replacement:?}")),
                        Some(b) => {
                            let a = ours(mine.replace(input, replacement));
                            // The oracle reads the replacement only when there is a match; Functions and Operators 3.1 makes an
                            // invalid replacement FORX0004 whatever the input (`fn:replace`, Error Conditions).
                            let lazy = a == Err("FORX0004") && b.is_ok() && !oracle.is_match(input);
                            if a != b && !lazy && !known(pattern, flags, "replace", input) {
                                differences.push(format!("{pattern:?} {flags:?} replace {input:?} {replacement:?}: ours {a:?}, oracle {b:?}"));
                            }
                        }
                    }
                }
            }
        }
    }
    std::panic::set_hook(quiet);
    eprintln!("the oracle panicked on {} calls, e.g. {:?}", oracle_panics.len(), oracle_panics.iter().take(5).collect::<Vec<_>>());
    assert!(compared > 10_000, "the corpus shrank: {compared} comparisons");
    assert!(
        differences.is_empty(),
        "{} differences ({compared} compared, {fallbacks} back-reference patterns):\n{}",
        differences.len(),
        differences.iter().take(3000).cloned().collect::<Vec<_>>().join("\n")
    );
}
