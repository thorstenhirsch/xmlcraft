//! Regular expressions cannot run for ever (#216): the patterns on which a backtracking engine takes exponential time finish at once in
//! XPath and XSLT, with the answers of the specification, and a back-reference pattern that could backtrack for ever is refused.

use std::sync::mpsc;
use std::time::Duration;

use xmlcraft_query::{Options, evaluate, transform};

/// The longest a call may take here; the backtracking engine took more than 15 s on 28 characters, and doubles with each one more.
const BOUND: Duration = Duration::from_secs(10);

/// Run `f` on a thread and give its result, failing the test when it takes longer than [`BOUND`].
fn within<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(f());
    });
    receive.recv_timeout(BOUND).unwrap_or_else(|_| panic!("{what} still runs after {BOUND:?}"))
}

fn xpath(expression: &str) -> Result<String, String> {
    let expression = expression.to_owned();
    within(&expression.clone(), move || {
        evaluate("<r/>", &expression, &Options::default())
            .map(|e| e.items.iter().map(|i| i.text.clone()).collect::<Vec<_>>().join(" "))
            .map_err(|e| e.code)
    })
}

/// 40 `a`s and a `!`: no match, and every way of dividing the `a`s among the repetitions is a way a backtracking engine tries.
const LONG: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa!";

#[test]
fn catastrophic_patterns_finish_at_once_in_xpath() {
    let input = format!("'{LONG}'");
    assert_eq!(xpath(&format!("matches({input}, '^(a+)+$')")), Ok("false()".into()));
    assert_eq!(xpath(&format!("matches({input}, '^(\\w+\\s?)+$')")), Ok("false()".into()));
    assert_eq!(xpath(&format!("matches({input}, '^(a|aa)+$')")), Ok("false()".into()));
    assert_eq!(xpath(&format!("matches({input}, '(a*)*b')")), Ok("false()".into()));
    assert_eq!(xpath(&format!("matches({input}, '^(a+)+!$')")), Ok("true()".into()));
    assert_eq!(xpath(&format!("replace({input}, '(a+)+b', 'x')")), Ok(format!("\"{LONG}\"")));
    assert_eq!(xpath(&format!("count(tokenize({input}, '(a+)+b'))")), Ok("1".into()));
    assert_eq!(xpath(&format!("count(analyze-string({input}, '(a+)+b')/*)")), Ok("1".into()));
    // Long input is fine too: a megabyte of it.
    assert_eq!(xpath("matches(string-join((1 to 200000) ! 'abcde'), '^(\\w+\\s?)+!$')"), Ok("false()".into()));
}

#[test]
fn a_back_reference_pattern_that_could_backtrack_for_ever_is_refused_and_others_run() {
    let input = format!("'{LONG}'");
    // Back-references need the backtracking engine; on this shape and input it is not run.
    assert_eq!(xpath(&format!("matches({input}, '^(a+)+\\1$')")), Err("XPDY0130".into()));
    // On short input, or without the nested repetition, it runs.
    assert_eq!(xpath("matches('abab', '^(a+)(b)\\1\\2$')"), Ok("true()".into()));
    assert_eq!(xpath("matches('aaaa', '^(a+)+\\1$')"), Ok("true()".into()));
    assert_eq!(xpath(&format!("matches({input}, '(a)\\1!')")), Ok("true()".into()));
    // A back-reference pattern whose input length raised to its number of unbounded repetitions is over 10^9 is refused too.
    assert_eq!(xpath("matches(string-join((1 to 100000) ! 'word '), '(\\w+) \\1')"), Ok("true()".into()));
    assert_eq!(xpath("matches(string-join((1 to 100000) ! 'word '), '(\\w+).*\\1')"), Err("XPDY0130".into()));
    // Optional and bounded repetitions multiply the ways too: forty `a?` in a row ran past 20 s with no unbounded repetition at all.
    let optional = "a?".repeat(40);
    assert_eq!(xpath(&format!("matches({input}, '^(x?)\\1{optional}$')")), Err("XPDY0130".into()));
    assert_eq!(xpath(&format!("matches({input}, '^(x?)\\1{}$')", "a{0,3}".repeat(40))), Err("XPDY0130".into()));
    // A few of them, reluctant quantifiers and `(?:…)` groups are no reason to refuse.
    assert_eq!(xpath(&format!("matches({input}, '^(?:a)(a)?\\1a*?a??!$')")), Ok("true()".into()));
    assert_eq!(xpath("replace('Mum mom Dad', '([md])[aeiou]\\1', 'x', 'i')"), Ok("\"x x x\"".into()));
}

#[test]
fn a_pattern_too_large_for_its_input_is_refused_not_run_for_minutes() {
    // A pattern whose automaton would need more than 32 MiB is refused when compiled (XPDY0130, a limit), not built; `a{1000000}`
    // fits, and a count above a million goes to the backtracking engine (QT3 cbcl-matches-038).
    assert_eq!(xpath("matches('a', '(\\w{1000}){1000}')"), Err("XPDY0130".into()));
    assert_eq!(xpath("matches('aaa', 'a{2147483647}')"), Ok("false()".into()));
    assert_eq!(xpath("matches('a', 'a{1000000}')"), Ok("false()".into()));
    assert_eq!(xpath("matches('aaa', 'a{3}')"), Ok("true()".into()));
}

#[test]
fn catastrophic_patterns_finish_at_once_in_xslt() {
    let sheet = format!(
        r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><out><xsl:value-of select="matches('{LONG}', '^(a+)+$'), replace('{LONG}', '(a+)+b', 'x') = '{LONG}', count(tokenize('{LONG}', '(\w+\s?)+b'))"/></out></xsl:template></xsl:stylesheet>"#
    );
    let result = within("the stylesheet", move || transform("<r/>", &sheet).map(|t| t.text).map_err(|e| e.message));
    let text = result.expect("transforms");
    assert!(text.contains("<out>false true 1</out>"), "{text}");
}

#[test]
fn blocks_of_unicode_and_categories_in_guarded_patterns() {
    // XPath names the blocks of the Unicode database besides those of XML Schema (QT3 re00256, fn-replace-58).
    assert_eq!(xpath("matches('\u{1F600}', '^\\p{IsEmoticons}$')"), Ok("true()".into()));
    assert_eq!(xpath("matches('\u{20D0}', '\\p{IsCombiningDiacriticalMarksforSymbols}')"), Ok("true()".into()));
    assert_eq!(xpath("matches('a', '\\p{IsNoSuchBlock}')"), Err("FORX0002".into()));
    // The braces of `\p{…}` are no repetition: a back-reference pattern naming sets runs on long input.
    assert_eq!(xpath("matches(string-join((1 to 100000) ! 'a'), '(\\p{L})\\1')"), Ok("true()".into()));
}

#[test]
fn a_back_reference_pattern_that_never_ends_does_not_run_as_written() {
    // Each of these ran for ever in the backtracking engine, on four characters.
    let patterns = [
        r"(\d)\1+?",
        r"(\d)\1*?\1+?",
        r"^(\d+){2,}?a\1$",
        r"^(\d+){2}?a\1$",
        r"^(\d+){2,3}?a\1$",
        r"^(\d{1,2}){2,}?a\1$",
        r"^(\d)\1{2,}?a$",
        r"^(2)\1{2}?a$",
        r"^(2)(?:\1|x){2,}?a$",
        r"(a)\1|^(\d+){2,}?a$",
    ];
    for pattern in patterns {
        // `matches` asks only whether there is a match, which the greedy pattern answers.
        assert_eq!(xpath(&format!("matches('22a3', '{pattern}')")), xpath(&format!("matches('22a3', '{}')", pattern.replace("}?", "}").replace("+?", "+").replace("*?", "*"))), "{pattern}");
        // The others give what matched, which depends on reluctance, and refuse.
        for call in ["replace('22a3', 'P', 'x')", "tokenize('22a3', 'P')", "analyze-string('22a3', 'P')"] {
            let call = call.replace('P', pattern);
            assert_eq!(xpath(&call), Err("XPDY0130".into()), "{call}");
        }
    }
    assert_eq!(xpath(r"matches('2222', '^(2)\1+?$')"), Ok("true()".into()));
    assert_eq!(xpath(r"matches('22a22', '^(\d+){1,}?a\1$')"), Ok("true()".into()));
    // The `x` flag skips white space, so it hides nothing.
    assert_eq!(xpath(r"replace('22a3', '^(\d+) {2 ,} ?a\1$', 'x', 'x')"), Err("XPDY0130".into()));
    // Only quantifiers are made greedy, and only they are refused: not what a class or an escape holds, nor `(?:`.
    assert_eq!(xpath(r"replace('aa+?', '(a)\1[+?]+?', 'x')"), Ok("\"x?\"".into()));
    assert_eq!(xpath(r"replace('aa??b', '(a)\1\??\??b', 'x')"), Ok("\"x\"".into()));
    assert_eq!(xpath(r"replace('abab', '(?:a)(b)a\1', 'x')"), Ok("\"x\"".into()));
    assert_eq!(xpath(r"matches('a)?a', '^(a)[)][?]??\1$')"), Ok("true()".into()));
    // Greedy, or reluctant on a single character: the pattern runs as written.
    assert_eq!(xpath(r"replace('2222', '(\d)\1+', 'x')"), Ok("\"x\"".into()));
    assert_eq!(xpath(r"replace('22-22', '(\d)\1.*?-', 'x')"), Ok("\"x22\"".into()));
}
