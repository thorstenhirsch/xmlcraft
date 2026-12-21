//! Deeply nested expressions (#217): parsing took 2^depth time (60 levels would take years), and a deep enough nesting overflowed the
//! stack and aborted the app. The parser (`vendor/xee-xpath-ast`) now parses in linear time and refuses more than
//! `MAX_NESTING_DEPTH` levels with XPST0003. Every run here is on a thread with a 2 MiB stack (the default for spawned threads) and must
//! finish within a generous bound; a test that took longer would fail, not hang.

use std::sync::mpsc;
use std::time::Duration;

use xee_xpath_ast::MAX_NESTING_DEPTH;
use xmlcraft_query::{MAX_STYLESHEET_DEPTH, Options, QueryError, compile, evaluate, transform};

/// One expression of each nesting form, `n` levels deep inside `count(…)` (which, with the expression itself, adds two levels).
fn forms(n: usize) -> Vec<(&'static str, String)> {
    let forms = [
        ("parentheses", format!("{}1{}", "(".repeat(n), ")".repeat(n))),
        ("predicates", format!("{}1{}", ".[".repeat(n), "]".repeat(n))),
        ("function calls", format!("{}1{}", "abs(".repeat(n), ")".repeat(n))),
        ("square arrays", format!("{}1{}", "[".repeat(n), "]".repeat(n))),
        ("curly arrays", format!("{}1{}", "array{".repeat(n), "}".repeat(n))),
        ("maps", format!("{}1{}", "map{1:".repeat(n), "}".repeat(n))),
        ("inline functions", format!("{}1{}", "function(){".repeat(n), "}".repeat(n))),
        ("if", format!("{}1{}", "if (1) then ".repeat(n), " else 0".repeat(n))),
        ("let", format!("{}1", "let $x := 1 return ".repeat(n))),
        ("for", format!("{}1", "for $x in 1 return ".repeat(n))),
    ];
    forms.into_iter().map(|(form, e)| (form, format!("count({e})"))).collect()
}

/// `f()` on a thread with a 2 MiB stack, within two minutes.
fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, receive) = mpsc::channel();
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let _ = send.send(f());
        })
        .expect("a thread");
    receive.recv_timeout(Duration::from_secs(120)).expect("finishes within two minutes")
}

fn run(expression: String) -> Result<usize, QueryError> {
    on_small_stack(move || evaluate("<a/>", &expression, &Options::default()).map(|r| r.count))
}

fn is_too_deep(result: &Result<usize, QueryError>) -> bool {
    matches!(result, Err(e) if e.code == "XPST0003" && e.message.contains(&MAX_NESTING_DEPTH.to_string()))
}

#[test]
fn sixty_levels_of_every_form_evaluate() {
    for (form, expression) in forms(60) {
        assert_eq!(run(expression).map_err(|e| e.message), Ok(1), "{form}");
    }
}

/// The limit fits the stack: the deepest expression the parser accepts is parsed, compiled and run on a 2 MiB stack.
#[test]
fn the_deepest_allowed_nesting_runs_on_a_small_stack() {
    for (form, expression) in forms(MAX_NESTING_DEPTH - 2) {
        assert_eq!(run(expression).map_err(|e| e.message), Ok(1), "{form}");
    }
    for (form, expression) in forms(MAX_NESTING_DEPTH - 1) {
        let result = run(expression);
        assert!(is_too_deep(&result), "{form}: {result:?}");
    }
}

#[test]
fn deeper_nesting_is_a_static_error_not_a_crash() {
    for n in [MAX_NESTING_DEPTH, 100_000] {
        for (form, expression) in forms(n) {
            let result = run(expression.clone());
            assert!(is_too_deep(&result), "{form} at {n}: {result:?}");
            let compiled = on_small_stack(move || compile(&expression, &Options::default()).map(|()| 0));
            assert!(is_too_deep(&compiled), "{form} at {n}: {compiled:?}");
        }
    }
    let unclosed = on_small_stack(|| evaluate("<a/>", &"(".repeat(100_000), &Options::default()).map(|r| r.count));
    assert!(unclosed.is_err());
}

/// Types nest without being expressions: `array(array(…))` overflowed the stack although no expression nested.
#[test]
fn nested_types_are_capped_too() {
    let types = |n: usize| {
        [
            ("parenthesized type", format!("{}xs:integer{}", "(".repeat(n), ")".repeat(n))),
            ("array type", format!("{}xs:integer{}", "array(".repeat(n), ")".repeat(n))),
            ("map type", format!("{}xs:integer{}", "map(xs:string, ".repeat(n), ")".repeat(n))),
            ("function type", format!("{}xs:integer{}", "function(".repeat(n), ") as item()".repeat(n))),
        ]
        .map(|(form, t)| (form, format!("count(1 instance of {t})")))
    };
    // Just under the limit (the expression around the type takes a few levels) and far above it.
    for n in [60, MAX_NESTING_DEPTH - 8] {
        for (form, expression) in types(n) {
            assert_eq!(run(expression).map_err(|e| e.message), Ok(1), "{form} at {n}");
        }
    }
    for n in [MAX_NESTING_DEPTH + 1, 100_000] {
        for (form, expression) in types(n) {
            let result = run(expression);
            assert!(is_too_deep(&result), "{form} at {n}: {result:?}");
        }
    }
}

#[test]
fn the_error_says_what_is_wrong_and_where() {
    let Err(e) = run(format!("{}1{}", "(".repeat(1000), ")".repeat(1000))) else { panic!("an error") };
    assert_eq!(e.code, "XPST0003");
    assert!(e.message.contains("nests more than 256 levels"), "{}", e.message);
    assert_eq!(e.span.map(|s| s.start), Some(MAX_NESTING_DEPTH));
}

fn transform_on_small_stack(xslt: String) -> Result<String, String> {
    on_small_stack(move || transform("<a/>", &xslt).map(|t| t.text).map_err(|e| e.message))
}

fn sheet(body: &str) -> String {
    format!(
        r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output omit-xml-declaration="yes"/>{body}</xsl:stylesheet>"#
    )
}

/// XSLT reads its expressions (`select`, value templates) and patterns (`match`) with the same parser.
#[test]
fn stylesheets_get_the_same_limit() {
    let nested = |n: usize| format!("{}1{}", "(".repeat(n), ")".repeat(n));
    let deep_pattern = |n: usize| format!("{}a{}", "(".repeat(n), ")".repeat(n));
    let ok = sheet(&format!(
        r#"<xsl:template match="{}"><r n="{{{}}}"><xsl:value-of select="{}"/></r></xsl:template>"#,
        deep_pattern(60),
        nested(60),
        nested(60)
    ));
    assert_eq!(transform_on_small_stack(ok), Ok("<r n=\"1\">1</r>".to_owned()));
    for n in [MAX_NESTING_DEPTH, 100_000] {
        for body in [
            format!(r#"<xsl:template match="/"><xsl:value-of select="{}"/></xsl:template>"#, nested(n)),
            format!(r#"<xsl:template match="/"><r n="{{{}}}"/></xsl:template>"#, nested(n)),
            format!(r#"<xsl:template match="{}"/>"#, deep_pattern(n + 1)),
        ] {
            assert!(transform_on_small_stack(sheet(&body)).is_err(), "{n}: {body:.80}");
        }
    }
}

/// The engine reads a stylesheet's elements recursively too: about 125 nested `xsl:if` overflowed a 2 MiB stack. Deeper than
/// `MAX_STYLESHEET_DEPTH` is refused before the engine sees it.
#[test]
fn deeply_nested_stylesheet_elements_are_refused_not_a_crash() {
    let nested = |n: usize, open: &str, close: &str| {
        sheet(&format!(r#"<xsl:template match="/"><out>{}1{}</out></xsl:template>"#, open.repeat(n), close.repeat(n)))
    };
    // The stylesheet, the template and `out` are three levels.
    let allowed = MAX_STYLESHEET_DEPTH - 3;
    for (open, close) in [(r#"<xsl:if test="1">"#, "</xsl:if>"), (r#"<xsl:for-each select=".">"#, "</xsl:for-each>"), ("<x>", "</x>")] {
        let ok = transform_on_small_stack(nested(allowed, open, close));
        assert!(ok.as_deref().is_ok_and(|t| t.starts_with("<out>")), "{open}: {ok:?}");
        for n in [allowed + 1, 10_000] {
            let deep = transform_on_small_stack(nested(n, open, close));
            assert!(deep.as_ref().is_err_and(|e| e.contains(&format!("nested more than {MAX_STYLESHEET_DEPTH} levels"))), "{open} {n}: {deep:?}");
        }
    }
}
