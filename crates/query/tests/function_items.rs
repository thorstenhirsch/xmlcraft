//! A function item in a result (#220): it is an index into the functions of the program that made it, so it is written with that
//! program. Written with another one, a function inside a function panicked.

use xmlcraft_query::{Options, evaluate};

fn texts(expression: &str) -> Vec<String> {
    match evaluate("<a/>", expression, &Options::default()) {
        Ok(found) => found.items.into_iter().map(|i| i.text).collect(),
        Err(e) => panic!("{expression}: {}", e.message),
    }
}

#[test]
fn functions_in_a_result_are_written_without_a_panic() {
    for expression in [
        "function(){1}",
        "function(){function(){1}}",
        "[function($x){$x}]",
        "map{1: function(){function(){1}}}",
        "let $f := function(){1} return function(){$f}",
    ] {
        assert_eq!(texts(expression).len(), 1, "{expression}");
    }
}

#[test]
fn a_function_is_written_with_its_own_signature() {
    let written = texts("function($a as xs:integer) as xs:string { string($a) }").concat();
    assert!(written.contains("integer") && written.contains("string"), "{written}");
    // The second of two functions, not the first.
    let second = texts("(function($a as xs:date) { $a }, function($b as xs:boolean) { $b })[2]").concat();
    assert!(second.contains("boolean") && !second.contains("date"), "{second}");
}
