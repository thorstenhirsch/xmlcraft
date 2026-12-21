//! Long expressions that do not nest (#220): about 2,000 chained operators or 3,000 items of a sequence overflowed a 2 MiB stack and
//! aborted the process, because the engine's code is as deep as an expression is long. The parser now refuses more than
//! `MAX_EXPRESSION_TOKENS` tokens with XPST0003, compiling runs on a stack sized for the tokens (`src/stack.rs`), and the code
//! generator (`vendor/xee-ir`) clones, compiles and drops deep code without a deep stack. Every run here is on a thread with a 2 MiB
//! stack (the size of the validator's and the debugger's worker threads) and must finish within a bound; a test that took longer
//! would fail, not hang. `tests/nesting.rs` does the same for nesting.

use std::sync::mpsc;
use std::time::Duration;

use xee_xpath_ast::MAX_EXPRESSION_TOKENS;
use xmlcraft_query::{Limits, Options, QueryError, compile, evaluate, profile, transform};

/// The limit as the tests spell it, so that they also compile against a parser without it (to see them fail without the fix).
const LIMIT: usize = 30_000;

#[test]
fn the_limit_is_the_parsers() {
    assert_eq!(LIMIT, MAX_EXPRESSION_TOKENS);
}

/// `f()` on a thread with a 2 MiB stack, within three minutes.
fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, receive) = mpsc::channel();
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let _ = send.send(f());
        })
        .expect("a thread");
    receive.recv_timeout(Duration::from_secs(180)).expect("finishes within three minutes")
}

fn run(expression: String) -> Result<String, QueryError> {
    on_small_stack(move || evaluate("<a/>", &expression, &Options::default()).map(|r| r.items.first().map(|i| i.text.clone()).unwrap_or_default()))
}

/// One long flat expression of each form, `n` repetitions long, with the tokens of one repetition and its value.
fn forms(n: usize) -> Vec<(&'static str, usize, String, String)> {
    let rep = |s: &str| s.repeat(n);
    let count = (n + 1).to_string();
    vec![
        ("additions", 2, format!("1{}", rep(" + 1")), count.clone()),
        ("and", 2, format!("1{}", rep(" and 1")), "true()".to_owned()),
        ("or", 2, format!("0{}", rep(" or 0")), "false()".to_owned()),
        ("string concatenations", 2, format!("count('a'{})", rep(" || 'a'")), "1".to_owned()),
        ("simple maps", 2, format!("count(1{})", rep(" ! 1")), "1".to_owned()),
        ("path steps", 2, format!("count({})", rep("/a")), "0".to_owned()),
        ("unary minuses", 1, format!("{}1", rep("- ")), if n.is_multiple_of(2) { "1" } else { "-1" }.to_owned()),
        ("a sequence", 2, format!("count((1{}))", rep(",1")), count.clone()),
        ("a list of codes in a predicate", 2, format!("count(/a[. = ('x'{})])", rep(",'y'")), "0".to_owned()),
        ("a sequence in a loop", 2, format!("count(for $i in 1 to 2 return (1{}))", rep(",1")), (2 * (n + 1)).to_string()),
        ("predicates", 3, format!("count(/a{})", rep("[1]")), "1".to_owned()),
        ("unions", 3, format!("count(/a{})", rep(" | /a")), "1".to_owned()),
        ("arrows", 4, format!("1{}", rep(" => abs()")), "1".to_owned()),
        ("an array", 2, format!("array:size([1{}])", rep(",1")), count.clone()),
        ("let bindings", 5, format!("let $a := 1{} return $a", rep(", $a := 1")), "1".to_owned()),
        ("for bindings", 5, format!("count(for $a in 1{} return 1)", rep(", $a in 1")), "1".to_owned()),
        ("inline functions", 7, format!("count((1{}))", rep(", function(){1}")), count),
    ]
}

/// Every form about 3,000 tokens long (it overflowed the stack at 2,000 to 6,000) gives its value.
#[test]
fn long_flat_expressions_evaluate() {
    for (form, tokens, _, _) in forms(0) {
        let n = 3_000 / tokens;
        let (_, _, expression, value) = forms(n).into_iter().find(|f| f.0 == form).expect("the form");
        assert_eq!(run(expression).map_err(|e| e.message), Ok(value), "{form} ({n} repetitions)");
    }
}

/// Every form just under the limit runs on a 2 MiB stack: its value, or for the forms that make more than 65,536 constants or
/// functions in one function, the engine's limit as an error (XPDY0130), never a crash.
#[test]
fn the_longest_allowed_expressions_run_on_a_small_stack() {
    for (form, tokens, _, _) in forms(0) {
        // (Each form has up to 20 tokens around its repetitions.)
        let n = (LIMIT - 20) / tokens;
        let (_, _, expression, value) = forms(n).into_iter().find(|f| f.0 == form).expect("the form");
        match run(expression) {
            Ok(v) => assert_eq!(v, value, "{form}"),
            Err(e) => assert_eq!((e.code.as_str(), e.message.contains("too large to compile")), ("XPDY0130", true), "{form}: {e:?}"),
        }
    }
}

fn is_too_long(result: &Result<String, QueryError>) -> bool {
    matches!(result, Err(e) if e.code == "XPST0003" && e.message.contains("30,000 tokens"))
}

#[test]
fn longer_expressions_are_a_static_error_not_a_crash() {
    for (form, tokens, _, _) in forms(0) {
        // (Every repetition is at least one token.)
        for n in [LIMIT + 1, 200_000 / tokens] {
            let (_, _, expression, _) = forms(n).into_iter().find(|f| f.0 == form).expect("the form");
            let result = run(expression.clone());
            assert!(is_too_long(&result), "{form} at {n}: {result:?}");
            let compiled = on_small_stack(move || compile(&expression, &Options::default()).map(|()| String::new()));
            assert!(is_too_long(&compiled), "{form} at {n}: {compiled:?}");
        }
    }
}

#[test]
fn the_error_says_what_is_wrong_and_where() {
    let expression = format!("1{}", " + 1".repeat(LIMIT));
    let Err(e) = run(expression.clone()) else { panic!("an error") };
    assert_eq!(e.code, "XPST0003");
    assert!(e.message.contains("longer than 30,000 tokens"), "{}", e.message);
    // At the first token past the limit: `1` is the first token, then each ` + 1` two more, so token 2i + 1 is the `1` at 4i.
    let past = 4 * (LIMIT / 2);
    assert_eq!(e.span.map(|s| s.start), Some(past), "{}", expression.get(past.saturating_sub(4)..past + 4).unwrap_or_default());
}

/// Comments are not tokens, and neither a long run of them (the lexer called itself once per comment and overflowed the stack) nor
/// deeply nested ones (quadratic: 100,000 levels took 13 s) cost more than their length.
#[test]
fn comments_are_read_in_linear_time_without_recursion() {
    assert_eq!(run(format!("1{}", " (: a :)".repeat(200_000))).map_err(|e| e.message), Ok("1".to_owned()));
    let started = std::time::Instant::now();
    let nested = format!("{}{}1", "(:".repeat(100_000), ":)".repeat(100_000));
    assert_eq!(run(nested).map_err(|e| e.message), Ok("1".to_owned()));
    let unclosed = run("(:".repeat(100_000));
    assert!(unclosed.is_err(), "{unclosed:?}");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

/// The profiler (and the debugger, through the same hooked run) compile the same way.
#[test]
fn the_profiler_compiles_long_expressions_too() {
    let expression = format!("count((1{}))", ",1".repeat(5_000));
    let p = on_small_stack(move || profile("<a/>", &expression, &Options::default(), &Limits::default()).result.map(|r| r.count));
    assert_eq!(p, Ok(1));
    let too_long = format!("count((1{}))", ",1".repeat(LIMIT));
    let p = on_small_stack(move || profile("<a/>", &too_long, &Options::default(), &Limits::default()).result.map(|r| r.count));
    assert!(matches!(&p, Err(e) if e.code == "XPST0003"), "{p:?}");
}

fn transform_on_small_stack(xslt: String) -> Result<String, String> {
    on_small_stack(move || transform("<a/>", &xslt).map(|t| t.text).map_err(|e| e.message))
}

fn sheet(body: &str) -> String {
    format!(
        r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output omit-xml-declaration="yes"/>{body}</xsl:stylesheet>"#
    )
}

/// A template's instructions become one chain of code: about 1,700 sibling instructions overflowed a 2 MiB stack. The largest
/// declaration is measured (elements, attributes, texts, expression tokens) and compiled on a stack sized for it; beyond the limit the
/// stylesheet is refused.
#[test]
fn long_stylesheets_compile_on_a_small_stack_or_are_refused() {
    let template = |content: String| sheet(&format!(r#"<xsl:template match="/"><r>{content}</r></xsl:template>"#));
    let value_ofs = |n: usize| template(r#"<xsl:value-of select="1"/>"#.repeat(n));
    let elements = |n: usize| template("<x>a</x>".repeat(n));
    let variables = |n: usize| {
        sheet(&format!(
            r#"<xsl:template match="/">{}<r/></xsl:template>"#,
            (0..n).map(|i| format!(r#"<xsl:variable name="v{i}" select="1"/>"#)).collect::<String>()
        ))
    };
    let select = |n: usize| template(format!(r#"<xsl:value-of select="count((1{}))"/>"#, ",1".repeat(n)));
    let pattern = |n: usize| sheet(&format!(r#"<xsl:template match="a[not(@n = ('c'{}))]"><m/></xsl:template>"#, ",'c'".repeat(n)));
    let ok = transform_on_small_stack(value_ofs(5_000));
    assert!(ok.as_deref().is_ok_and(|t| t.starts_with("<r>111")), "{ok:.80?}");
    assert_eq!(transform_on_small_stack(elements(5_000)).map(|t| t.len()), Ok("<r></r>".len() + 5_000 * "<x>a</x>".len()));
    assert_eq!(transform_on_small_stack(variables(3_000)), Ok("<r/>".to_owned()));
    assert_eq!(transform_on_small_stack(select(10_000)), Ok("<r>10001</r>".to_owned()));
    assert_eq!(transform_on_small_stack(pattern(5_000)), Ok("<m/>".to_owned()));
    // (A `value-of` is 3 units: itself, its attribute and its one token; an `x` with its text 2; a variable 5.)
    for too_large in [value_ofs(LIMIT / 3 + 1), elements(LIMIT / 2 + 1), variables(LIMIT / 5 + 1)] {
        let refused = transform_on_small_stack(too_large);
        assert!(refused.as_ref().is_err_and(|e| e.contains("too large to compile")), "{refused:.200?}");
    }
    for too_long in [select(LIMIT), pattern(LIMIT)] {
        assert!(transform_on_small_stack(too_long).is_err());
    }
    // A literal element's static attribute is one instruction however long its text is, and indentation is none: an HTML template
    // with many styled elements is not too large. A value template in such an attribute is code, and counts.
    let styled =
        template("\n      <p style=\"color: red; margin: 0 0 4px 0; font: 12px/1.4 sans-serif; border-bottom: 1px solid\">a</p>".repeat(3_000));
    let written = transform_on_small_stack(styled);
    assert!(written.as_deref().is_ok_and(|t| t.matches("<p ").count() == 3_000), "{written:.200?}");
    let computed = template(r#"<p n="{count((1,2,3,4,5,6,7,8,9))}"/>"#.repeat(LIMIT / 10));
    assert!(transform_on_small_stack(computed).is_err_and(|e| e.contains("too large to compile")));
    // Many small templates are many declarations, each small.
    let templates = sheet(&(0..5_000).map(|i| format!(r#"<xsl:template match="a{i}"/>"#)).collect::<String>());
    assert_eq!(transform_on_small_stack(templates), Ok(String::new()));
}
