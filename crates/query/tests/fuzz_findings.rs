//! What `cargo xtask fuzz --as xpath|xquery|xslt` found, kept small.

use xmlcraft_query::{Options, evaluate};

const DOC: &str = "<a/>";

/// The code of the error `expression` ends in.
fn code(expression: &str) -> String {
    match evaluate(DOC, expression, &Options::default()) {
        Ok(found) => panic!("{expression} gave {:?}", found.items),
        Err(e) => e.code,
    }
}

#[test]
fn decimal_arithmetic_out_of_range_is_an_error_and_not_a_panic() {
    // Dividing integers gives a decimal, which cannot hold every integer.
    assert_eq!(code(r#"xs:positiveInteger("99999999999223372036854775807") div xs:positiveInteger("1")"#), "FOCA0001");
    assert_eq!(code("1 div 99999999999999999999999999999999999999"), "FOCA0001");
    // Rounding the largest decimal to tens goes past it.
    assert_eq!(code("round(79228162514264337593543950335.0, -1)"), "FOAR0002");
    assert_eq!(code("round-half-to-even(79228162514264337593543950335.0, -1)"), "FOAR0002");
}

#[test]
fn the_place_of_an_error_runs_forwards() {
    for expression in ["- ", "1 + ", "(  ", "for $x in  ", "a/ ", "é - "] {
        let error = evaluate(DOC, expression, &Options::default()).expect_err(expression);
        if let Some(span) = error.span {
            assert!(expression.get(span.clone()).is_some(), "{expression:?}: {span:?}");
        }
    }
}
