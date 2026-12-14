//! XmlCraft patch: regression tests for #217. Nested brackets took 2^depth
//! time to parse (60 levels would take years), and deep enough nesting
//! overflowed the stack. Every parse here must finish within a generous
//! bound. It runs on a thread with a 64 MiB stack: this crate's own tests
//! build it unoptimized, where chumsky's frames are many times larger than
//! in XmlCraft's builds (which optimize dependencies). That the limit fits a
//! 2 MiB stack is tested in `xmlcraft-query` (`tests/nesting.rs`), built
//! the way XmlCraft is.

use std::sync::mpsc;
use std::time::Duration;

use crate::ast;
use crate::error::ParserError;
use crate::pattern::Pattern;
use crate::{Namespaces, VariableNames, MAX_EXPRESSION_TOKENS, MAX_NESTING_DEPTH};

/// One expression of each nesting form, `n` levels deep (plus the level of
/// the expression itself).
fn forms(n: usize) -> Vec<(&'static str, String)> {
    vec![
        (
            "parentheses",
            format!("{}1{}", "(".repeat(n), ")".repeat(n)),
        ),
        (
            "predicates",
            format!("{}1{}", "a[".repeat(n), "]".repeat(n)),
        ),
        (
            "function calls",
            format!("{}1{}", "abs(".repeat(n), ")".repeat(n)),
        ),
        (
            "square arrays",
            format!("{}1{}", "[".repeat(n), "]".repeat(n)),
        ),
        (
            "curly arrays",
            format!("{}1{}", "array{".repeat(n), "}".repeat(n)),
        ),
        ("maps", format!("{}1{}", "map{1:".repeat(n), "}".repeat(n))),
        (
            "inline functions",
            format!("{}1{}", "function(){".repeat(n), "}".repeat(n)),
        ),
        (
            "comparisons",
            format!("{}1{}", "(1 = ".repeat(n), ")".repeat(n)),
        ),
        (
            "arrows",
            format!("{}1{}", "(1 => f(".repeat(n), "))".repeat(n)),
        ),
        (
            "if",
            format!("{}1{}", "if (1) then ".repeat(n), " else 0".repeat(n)),
        ),
        ("let", format!("{}1", "let $x := 1 return ".repeat(n))),
        ("for", format!("{}1", "for $x in 1 return ".repeat(n))),
        ("some", format!("{}1", "some $x in 1 satisfies ".repeat(n))),
        (
            "filters",
            format!("{}1{}", "((".repeat(n), ")[1])".repeat(n)),
        ),
    ]
}

/// `f()` on a thread with a 64 MiB stack, within a minute (a parse that
/// takes longer fails the test instead of hanging it).
fn on_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, receive) = mpsc::channel();
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            let _ = send.send(f());
        })
        .expect("a thread");
    receive
        .recv_timeout(Duration::from_secs(60))
        .expect("the parse finishes within a minute")
}

fn parse(src: String) -> Result<(), ParserError> {
    on_thread(move || {
        ast::XPath::parse(&src, &Namespaces::default(), &VariableNames::default()).map(|_| ())
    })
}

fn is_too_deep(result: &Result<(), ParserError>) -> bool {
    matches!(
        result,
        Err(ParserError::NestingTooDeep { limit, .. }) if *limit == MAX_NESTING_DEPTH
    )
}

#[test]
fn sixty_levels_of_every_form_parse() {
    for (form, src) in forms(60) {
        assert_eq!(parse(src), Ok(()), "{form}");
    }
}

#[test]
fn the_deepest_allowed_nesting_parses_and_one_more_level_does_not() {
    // The expression itself is the first level.
    let at_limit = MAX_NESTING_DEPTH - 1;
    for (form, src) in forms(at_limit) {
        if [
            "parentheses",
            "predicates",
            "function calls",
            "square arrays",
            "if",
            "let",
        ]
        .contains(&form)
        {
            assert_eq!(parse(src), Ok(()), "{form} at the limit");
        }
    }
    let (_, src) = forms(MAX_NESTING_DEPTH).swap_remove(0);
    let result = parse(src);
    assert!(is_too_deep(&result), "one level more: {result:?}");
}

#[test]
fn nesting_too_deep_is_an_error_not_a_stack_overflow() {
    for n in [MAX_NESTING_DEPTH + 1, 10_000, 100_000] {
        for (form, src) in forms(n) {
            let result = parse(src);
            assert!(is_too_deep(&result), "{form} at {n}: {result:?}");
        }
    }
}

#[test]
fn the_error_points_at_the_level_past_the_limit() {
    let src = format!("{}1{}", "(".repeat(1000), ")".repeat(1000));
    let error = on_thread(move || {
        ast::XPath::parse(&src, &Namespaces::default(), &VariableNames::default())
    });
    let Err(ParserError::NestingTooDeep { span, .. }) = error else {
        panic!("{error:?}")
    };
    // The expression is level 1 and each parenthesis one more.
    assert_eq!(span.start, MAX_NESTING_DEPTH);
}

#[test]
fn unclosed_nesting_fails_fast_without_overflowing() {
    for src in [
        "(".repeat(100_000),
        format!("{}1", "a[".repeat(100_000)),
        format!("{}1", "abs(".repeat(100_000)),
        format!("{}1", "map{1:".repeat(100_000)),
        format!("{}1,", "[".repeat(100_000)),
        format!("{}1", "(".repeat(200)),
        format!("{}1", "abs(".repeat(200)),
    ] {
        let result = parse(src);
        assert!(result.is_err(), "{result:?}");
    }
}

/// Levels are uncounted when a nested expression ends, including where
/// chumsky does not want its output, so siblings do not add up.
#[test]
fn siblings_do_not_add_up() {
    let n = 3 * MAX_NESTING_DEPTH;
    let sequence = vec!["(1)"; n].join(", ");
    let map = (0..n)
        .map(|i| format!("{i}: ({i})"))
        .collect::<Vec<_>>()
        .join(", ");
    let arguments = vec!["1"; n].join(", ");
    let predicates = "[1]".repeat(n);
    let conditions = vec!["(if (1) then 2 else 3)"; n].join(" + ");
    for src in [
        sequence,
        format!("map{{{map}}}"),
        format!("concat({arguments})"),
        format!("a{predicates}"),
        conditions,
    ] {
        assert_eq!(parse(src), Ok(()));
    }
}

/// A level the parser enters and then gives up on is uncounted by the
/// backtracking: a placeholder argument `?` is first tried as an expression
/// (a unary lookup), which fails.
#[test]
fn backtracking_restores_the_depth() {
    let placeholders = vec!["?"; 3 * MAX_NESTING_DEPTH].join(", ");
    assert_eq!(parse(format!("concat({placeholders})")), Ok(()));
}

#[test]
fn value_templates_are_capped_too() {
    let ok = format!("{}1{}}}", "(".repeat(60), ")".repeat(60));
    let deep = format!("{}1{}}}", "(".repeat(10_000), ")".repeat(10_000));
    let parse_template = |src: String| {
        on_thread(move || {
            ast::XPath::parse_value_template(
                &src,
                &Namespaces::default(),
                &VariableNames::default(),
            )
            .map(|_| ())
        })
    };
    assert_eq!(parse_template(ok), Ok(()));
    assert!(is_too_deep(&parse_template(deep)));
}

#[test]
fn patterns_are_capped_too() {
    let parse_pattern = |src: String| {
        on_thread(move || {
            Pattern::parse(&src, &Namespaces::default(), &VariableNames::default()).map(|_| ())
        })
    };
    let ok = format!("{}a{}", "(".repeat(60), ")".repeat(60));
    assert_eq!(parse_pattern(ok), Ok(()));
    let predicates = format!("a{}{}", "[a".repeat(60), "]".repeat(60));
    assert_eq!(parse_pattern(predicates), Ok(()));
    for n in [MAX_NESTING_DEPTH + 1, 100_000] {
        let deep = format!("{}a{}", "(".repeat(n), ")".repeat(n));
        assert!(is_too_deep(&parse_pattern(deep)), "{n}");
        // The predicate's expression is the first level, the arrays in it
        // the others.
        let deep = format!("a{}1{}", "[".repeat(n + 1), "]".repeat(n + 1));
        assert!(is_too_deep(&parse_pattern(deep)), "{n}");
    }
}

// XmlCraft patch: regression tests for #220. Long flat expressions made code
// as deep as they were long; more than `MAX_EXPRESSION_TOKENS` tokens is an
// error at the first token past the limit, in every entry point.
#[test]
fn long_expressions_are_capped() {
    let parse_xpath = |src: String| {
        on_thread(move || {
            ast::XPath::parse(&src, &Namespaces::default(), &VariableNames::default()).map(|_| ())
        })
    };
    let is_too_long = |r: &Result<(), ParserError>| matches!(r, Err(ParserError::TooLong { limit, .. }) if *limit == MAX_EXPRESSION_TOKENS);
    // `1` and then two tokens for each ` + 1`.
    let chain = |n: usize| format!("1{}", " + 1".repeat(n));
    let allowed = (MAX_EXPRESSION_TOKENS - 1) / 2;
    assert_eq!(parse_xpath(chain(allowed)), Ok(()));
    let r = parse_xpath(chain(allowed + 1));
    assert!(is_too_long(&r), "{r:?}");
    assert_eq!(r.map_err(|e| e.span().start), Err(4 * (allowed + 1)));
    // Comments are not tokens.
    assert_eq!(
        parse_xpath(format!("1{}", " (: c :)".repeat(MAX_EXPRESSION_TOKENS))),
        Ok(())
    );
    let pattern = format!("a{}", "|a".repeat(MAX_EXPRESSION_TOKENS));
    let r = on_thread(move || {
        Pattern::parse(&pattern, &Namespaces::default(), &VariableNames::default()).map(|_| ())
    });
    assert!(is_too_long(&r), "{r:?}");
    // A value template counts the text after its `}` too (the parser reads
    // to the end of what it is given).
    let template = format!("1}}{}", " x".repeat(MAX_EXPRESSION_TOKENS));
    let r = on_thread(move || {
        ast::XPath::parse_value_template(
            &template,
            &Namespaces::default(),
            &VariableNames::default(),
        )
        .map(|_| ())
    });
    assert!(is_too_long(&r), "{r:?}");
}
