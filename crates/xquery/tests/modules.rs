//! Library modules and module import (XQuery 3.1 §4.12 Module Import, §5 Modules): reading library modules, the static errors of
//! imports, resolution of location hints, visibility (`%private`), cycles, limits, and evaluation across modules.

use std::sync::{Arc, Mutex};

use xmlcraft_xquery::modules::{MAX_IMPORT_DEPTH, MAX_MODULES};
use xmlcraft_xquery::{
    MemoryModules, ModuleResolver, ModuleSource, Modules, Options, ParamValue, Serialization, Variable, check, evaluate, parse, update,
};

fn source(location: &str, text: &str) -> ModuleSource {
    ModuleSource { location: location.to_owned(), text: text.to_owned() }
}

/// Options that find `modules` by location (the query is at `/q/main.xq`).
fn options(modules: &[(&str, &str)]) -> Options {
    let memory = MemoryModules { modules: modules.iter().map(|(l, t)| source(l, t)).collect(), by_namespace: Vec::new(), resources: Vec::new() };
    Options { modules: Some(Modules(Arc::new(memory))), location: "/q/main.xq".to_owned(), serialize: Some(Serialization::Xml), ..Options::default() }
}

fn run(query: &str, modules: &[(&str, &str)]) -> String {
    match evaluate(query, None, &options(modules)) {
        Ok(o) => o.serialized.unwrap_or_default(),
        Err(e) => panic!("{query:?} failed: {} {}", e.code, e.message),
    }
}

fn fails(query: &str, modules: &[(&str, &str)]) -> (String, String) {
    match evaluate(query, None, &options(modules)) {
        Ok(o) => panic!("{query:?} should fail, gave {:?}", o.serialized),
        Err(e) => (e.code, e.message),
    }
}

const MATH: &str = r#"module namespace m = "urn:math";
declare variable $m:base := 10;
declare %private variable $m:secret := 7;
declare function m:add($a, $b) { $a + $b + m:zero() };
declare %private function m:zero() { 0 };
declare function m:secret() { $m:secret };
"#;

#[test]
fn a_library_module_parses_and_its_names_must_be_in_its_namespace() {
    let module = parse(MATH, &Options::default()).expect("a library module");
    assert_eq!(module.library, Some(("m".to_owned(), "urn:math".to_owned())));
    assert!(module.body.is_none());
    // XQST0048: a function or a variable of another namespace
    for q in [
        "module namespace m = 'urn:m'; declare function local:f() { 1 };",
        "module namespace m = 'urn:m'; declare namespace o = 'urn:o'; declare variable $o:x := 1;",
        "module namespace m = 'urn:m'; declare variable $x := 1;",
    ] {
        assert_eq!(parse(q, &Options::default()).map(|_| ()).map_err(|e| e.code), Err("XQST0048".to_owned()), "{q}");
    }
    // XQST0088: an empty target namespace, in the module declaration and in an import
    assert_eq!(parse("module namespace m = '';", &Options::default()).map(|_| ()).map_err(|e| e.code), Err("XQST0088".to_owned()));
    assert_eq!(parse("import module namespace m = ''; 1", &Options::default()).map(|_| ()).map_err(|e| e.code), Err("XQST0088".to_owned()));
    // XQST0047: one namespace imported twice (with another prefix too)
    let twice = "import module namespace a = 'urn:m' at 'a.xqm'; import module namespace b = 'urn:m' at 'b.xqm'; 1";
    let e = parse(twice, &Options::default()).map(|_| ()).expect_err("imported twice");
    assert_eq!(e.code, "XQST0047");
    assert_eq!(e.span.map(|s| &twice[s]), Some("import module namespace b = 'urn:m' at 'b.xqm'"), "the second import is the place");
    // XQST0106 and XQST0116: %public and %private, or one of them twice
    for (q, code) in [
        ("declare %private %public function local:f() { 1 }; 1", "XQST0106"),
        ("declare %public %public function local:f() { 1 }; 1", "XQST0106"),
        ("declare %private %private variable $v := 1; 1", "XQST0116"),
        ("declare %public %private variable $v := 1; 1", "XQST0116"),
    ] {
        assert_eq!(parse(q, &Options::default()).map(|_| ()).map_err(|e| e.code), Err(code.to_owned()), "{q}");
    }
    assert!(parse("declare %private function local:f() { 1 }; declare %public variable $v := 1; 1", &Options::default()).is_ok());
    // XQST0033: two imports bind one prefix
    assert_eq!(
        parse("import module namespace a = 'urn:x'; import module namespace a = 'urn:y'; 1", &Options::default()).map(|_| ()).map_err(|e| e.code),
        Err("XQST0033".to_owned())
    );
}

#[test]
fn a_library_module_is_checked_alone_but_not_run() {
    assert_eq!(check(MATH, &Options::default()), Ok(()));
    let e = check("module namespace m = 'urn:m'; declare function m:f() { $m:nope };", &Options::default()).expect_err("undeclared");
    assert_eq!(e.code, "XPST0008");
    let e = evaluate(MATH, None, &Options::default()).expect_err("a library module has no body");
    assert_eq!(e.code, "XPST0003");
    assert!(e.message.contains("library module") && e.message.contains("import module namespace m = \"urn:math\""), "{}", e.message);
}

#[test]
fn public_functions_and_variables_are_seen_and_private_ones_are_not() {
    let modules = [("/q/math.xqm", MATH)];
    let q = "import module namespace m = 'urn:math' at 'math.xqm'; (m:add(1, 2), $m:base, m:secret())";
    assert_eq!(run(q, &modules), "3 10 7", "a private function and variable are used inside their module");
    // A prefix of the query's own for the namespace works as well as the import's.
    assert_eq!(run("import module 'urn:math' at 'math.xqm'; declare namespace x = 'urn:math'; x:add(2, 2)", &modules), "4");
    // function references and partial applications of imported functions
    assert_eq!(run("import module namespace m = 'urn:math' at 'math.xqm'; (m:add#2(1, 1), m:add(?, 5)(1))", &modules), "2 6");
    // %private: not seen by the importer (XPST0017 for a function, XPST0008 for a variable)
    let (code, message) = fails("import module namespace m = 'urn:math' at 'math.xqm'; m:zero()", &modules);
    assert_eq!(code, "XPST0017");
    assert!(message.contains("private"), "{message}");
    assert_eq!(fails("import module namespace m = 'urn:math' at 'math.xqm'; m:zero#0", &modules).0, "XPST0017");
    assert_eq!(fails("import module namespace m = 'urn:math' at 'math.xqm'; $m:secret", &modules).0, "XPST0008");
    // a function that is not declared at all
    assert_eq!(fails("import module namespace m = 'urn:math' at 'math.xqm'; m:nope()", &modules).0, "XPST0017");
}

#[test]
fn a_module_sees_only_the_modules_it_imports_itself() {
    let a = "module namespace a = 'urn:a'; import module namespace b = 'urn:b' at 'b.xqm'; declare function a:f() { b:g() + 1 };";
    let b = "module namespace b = 'urn:b'; declare function b:g() { 41 };";
    let modules = [("/q/a.xqm", a), ("/q/b.xqm", b)];
    assert_eq!(run("import module namespace a = 'urn:a' at 'a.xqm'; a:f()", &modules), "42");
    // b is imported by a, not by the main module: its functions are not the main module's to call.
    let (code, message) = fails("import module namespace a = 'urn:a' at 'a.xqm'; declare namespace b = 'urn:b'; b:g()", &modules);
    assert_eq!(code, "XPST0017");
    assert!(message.contains("does not import"), "{message}");
}

#[test]
fn location_hints_are_relative_to_the_importing_module() {
    let lib = "module namespace a = 'urn:a'; import module namespace c = 'urn:c' at '../common/c.xqm'; declare function a:f() { c:v() };";
    let common = "module namespace c = 'urn:c'; declare function c:v() { 'common' };";
    let modules = [("/q/lib/a.xqm", lib), ("/q/common/c.xqm", common)];
    assert_eq!(run("import module namespace a = 'urn:a' at 'lib/a.xqm'; a:f()", &modules), "common");
    // two hints: the modules of both are read
    let a1 = "module namespace a = 'urn:a'; declare function a:one() { 1 };";
    let a2 = "module namespace a = 'urn:a'; declare function a:two() { 2 };";
    let modules = [("/q/a1.xqm", a1), ("/q/a2.xqm", a2)];
    assert_eq!(run("import module namespace a = 'urn:a' at 'a1.xqm', 'a2.xqm'; a:one() + a:two()", &modules), "3");
}

#[test]
fn what_is_not_found_or_not_a_library_of_the_namespace_is_xqst0059() {
    let q = "import module namespace m = 'urn:math' at 'nowhere.xqm'; 1";
    let e = evaluate(q, None, &options(&[("/q/math.xqm", MATH)])).expect_err("not found");
    assert_eq!(e.code, "XQST0059");
    assert_eq!(e.span.map(|s| &q[s]), Some("import module namespace m = 'urn:math' at 'nowhere.xqm';"), "the import is the place");
    // with no resolver at all
    assert_eq!(
        evaluate("import module namespace m = 'urn:m'; 1", None, &Options::default()).map(|_| ()).map_err(|e| e.code),
        Err("XQST0059".to_owned())
    );
    // a module of another namespace, a main module
    assert_eq!(fails("import module namespace m = 'urn:other' at 'math.xqm'; 1", &[("/q/math.xqm", MATH)]).0, "XQST0059");
    assert_eq!(fails("import module namespace m = 'urn:m' at 'main2.xq'; 1", &[("/q/main2.xq", "1 + 1")]).0, "XQST0059");
    // the engine's own namespace cannot be imported
    assert_eq!(
        fails(
            "import module namespace i = 'http://xmlcraft.org/ns/xquery-internal' at 'i.xqm'; 1",
            &[("/q/i.xqm", "module namespace i = 'http://xmlcraft.org/ns/xquery-internal'; declare function i:raise($a, $b) { 1 };")]
        )
        .0,
        "XQST0059"
    );
}

#[test]
fn errors_in_a_library_module_name_the_module_and_the_place_in_it() {
    let broken = "module namespace b = 'urn:b';\ndeclare function b:f() {\n  1 +\n};";
    let q = "import module namespace b = 'urn:b' at 'b.xqm'; b:f()";
    let e = evaluate(q, None, &options(&[("/q/b.xqm", broken)])).expect_err("syntax error");
    assert_eq!(e.code, "XPST0003");
    assert!(e.message.contains("/q/b.xqm") && e.message.contains("line 4"), "{}", e.message);
    assert_eq!(e.span.map(|s| &q[s]), Some("import module namespace b = 'urn:b' at 'b.xqm';"));
    // a static error found compiling it
    let undeclared = "module namespace b = 'urn:b';\ndeclare function b:f() { $b:nope };";
    let e = evaluate(q, None, &options(&[("/q/b.xqm", undeclared)])).expect_err("undeclared");
    assert_eq!(e.code, "XPST0008");
    assert!(e.message.contains("/q/b.xqm") && e.message.contains("line 2"), "{}", e.message);
}

#[test]
fn duplicates_across_modules_are_xqst0034_and_xqst0049() {
    let a1 = "module namespace a = 'urn:a'; declare function a:f() { 1 }; declare variable $a:v := 1;";
    let a2 = "module namespace a = 'urn:a'; declare function a:f() { 2 };";
    let a3 = "module namespace a = 'urn:a'; declare variable $a:v := 2;";
    assert_eq!(fails("import module namespace a = 'urn:a' at 'a1.xqm', 'a2.xqm'; a:f()", &[("/q/a1.xqm", a1), ("/q/a2.xqm", a2)]).0, "XQST0034");
    assert_eq!(fails("import module namespace a = 'urn:a' at 'a1.xqm', 'a3.xqm'; $a:v", &[("/q/a1.xqm", a1), ("/q/a3.xqm", a3)]).0, "XQST0049");
    // the main module declaring what a module it imports declares
    assert_eq!(fails("import module namespace a = 'urn:a' at 'a2.xqm'; declare function a:f() { 3 }; a:f()", &[("/q/a2.xqm", a2)]).0, "XQST0034");
}

#[test]
fn cyclic_imports_are_allowed_and_a_variable_that_needs_itself_is_xqdy0054() {
    // a imports b and b imports a, and their functions use each other's: allowed in XQuery 3.1 (the 1.0 erratum's XQST0093 is
    // gone; QT3 errata8-002a)
    let a = "module namespace a = 'urn:a'; import module namespace b = 'urn:b' at 'b.xqm'; declare function a:f() { $b:v * 2 }; declare function a:ten() { 10 };";
    let b = "module namespace b = 'urn:b'; import module namespace a = 'urn:a' at 'a.xqm'; declare variable $b:v := a:ten() + 11;";
    assert_eq!(run("import module namespace a = 'urn:a' at 'a.xqm'; a:f()", &[("/q/a.xqm", a), ("/q/b.xqm", b)]), "42");
    // mutual recursion across two modules
    let even = "module namespace e = 'urn:e'; import module namespace o = 'urn:o' at 'o.xqm'; declare function e:even($n) { if ($n = 0) then true() else o:odd($n - 1) };";
    let odd = "module namespace o = 'urn:o'; import module namespace e = 'urn:e' at 'e.xqm'; declare function o:odd($n) { if ($n = 0) then false() else e:even($n - 1) };";
    assert_eq!(
        run("import module namespace e = 'urn:e' at 'e.xqm'; (e:even(10), e:even(7))", &[("/q/e.xqm", even), ("/q/o.xqm", odd)]),
        "true false"
    );
    // a module that imports itself
    let selfish = "module namespace s = 'urn:s'; import module namespace s2 = 'urn:s' at 's.xqm'; declare function s:f() { 1 };";
    assert_eq!(run("import module namespace s = 'urn:s' at 's.xqm'; s:f()", &[("/q/s.xqm", selfish)]), "1");
    // a's function reads b's variable, whose initializer calls a's function: XQDY0054 (QT3 errata8-001a)
    let a = "module namespace a = 'urn:a'; import module namespace b = 'urn:b' at 'b.xqm'; declare function a:f() { $b:v };";
    let b = "module namespace b = 'urn:b'; import module namespace a = 'urn:a' at 'a.xqm'; declare variable $b:v := a:f();";
    let (code, message) = fails("import module namespace a = 'urn:a' at 'a.xqm'; a:f()", &[("/q/a.xqm", a), ("/q/b.xqm", b)]);
    assert_eq!(code, "XQDY0054");
    assert!(message.contains("$b:v"), "{message}");
    // two variables of two modules that read each other (QT3 modules-28a)
    let d1 = "module namespace d1 = 'urn:d1'; import module namespace d2 = 'urn:d2' at 'd2.xqm'; declare variable $d1:var as xs:integer := $d2:var;";
    let d2 = "module namespace d2 = 'urn:d2'; import module namespace d1 = 'urn:d1' at 'd1.xqm'; declare variable $d2:var as xs:integer := $d1:var;";
    assert_eq!(fails("import module namespace d1 = 'urn:d1' at 'd1.xqm'; $d1:var", &[("/q/d1.xqm", d1), ("/q/d2.xqm", d2)]).0, "XQDY0054");
}

#[test]
fn globals_are_initialized_after_what_they_read() {
    // a variable read before its declaration, directly and through a function
    assert_eq!(run("declare variable $a := $b + 1; declare variable $b := 41; $a", &[]), "42");
    assert_eq!(run("declare variable $a := local:f(); declare function local:f() { $b * 2 }; declare variable $b := 21; $a", &[]), "42");
    // a local variable of the same name is not the global
    assert_eq!(run("declare variable $x := local:f(); declare function local:f() { let $x := 1 return $x + 1 }; $x", &[]), "2");
    // a cycle in one module, when it is met while initializing
    assert_eq!(fails("declare variable $a := $b; declare variable $b := $a; $a", &[]).0, "XQDY0054");
    assert_eq!(fails("declare variable $a := local:f(); declare function local:f() { $a }; $a", &[]).0, "XQDY0054");
    // a cycle only in the text, in a branch never taken, is no error (QT3 K2-InternalVariablesWithout-1b)
    let q = "declare variable $v := local:f(); declare function local:f() { if (current-date() lt xs:date('1990-01-01')) then $v + 1 else 22 }; $v";
    assert_eq!(run(q, &[]), "22");
    // and the variables of a cycle keep their values once they have them
    let q = "declare variable $n := local:f(false()); declare function local:f($again) { if ($again) then $n else 5 }; ($n, local:f(true()))";
    assert_eq!(run(q, &[]), "5 5");
    // a reference to a function of no arguments is a function, not its value
    assert_eq!(
        run("declare variable $a := 1; declare function local:f() { $a }; declare variable $b := local:f#0; ($b(), $b instance of function(*))", &[]),
        "1 true"
    );
}

/// A resolver that makes a new module for every location it is asked for, each importing the next: an endless chain.
struct Endless {
    asked: Mutex<usize>,
}

impl ModuleResolver for Endless {
    fn resolve(&self, namespace: &str, _: &[String], _: &str) -> Result<Vec<ModuleSource>, String> {
        let mut asked = self.asked.lock().map_err(|_| "poisoned".to_owned())?;
        *asked += 1;
        let n: usize = namespace.trim_start_matches("urn:n").parse().unwrap_or(0);
        let text =
            format!("module namespace m = '{namespace}'; import module namespace n = 'urn:n{}' at 'x'; declare function m:f() {{ 1 }};", n + 1);
        Ok(vec![source(&format!("/m/{n}.xqm"), &text)])
    }
}

/// A resolver that gives many modules for one import.
struct Many;

impl ModuleResolver for Many {
    fn resolve(&self, namespace: &str, _: &[String], _: &str) -> Result<Vec<ModuleSource>, String> {
        Ok((0..1000)
            .map(|i| source(&format!("/m/{i}.xqm"), &format!("module namespace m = '{namespace}'; declare function m:f{i}() {{ {i} }};")))
            .collect())
    }
}

#[test]
fn the_number_and_depth_of_modules_are_bounded() {
    let endless = Arc::new(Endless { asked: Mutex::new(0) });
    let o = Options { modules: Some(Modules(endless.clone())), ..Options::default() };
    let e = evaluate("import module namespace n = 'urn:n0' at 'x'; 1", None, &o).expect_err("too deep");
    assert_eq!(e.code, "XMLC0010");
    assert!(*endless.asked.lock().expect("lock") <= MAX_IMPORT_DEPTH + 1);
    let o = Options { modules: Some(Modules(Arc::new(Many))), ..Options::default() };
    let e = evaluate("import module namespace n = 'urn:many' at 'x'; 1", None, &o).expect_err("too many");
    assert_eq!(e.code, "XMLC0010");
    assert!(e.message.contains(&MAX_MODULES.to_string()), "{}", e.message);
}

#[test]
fn a_module_with_the_main_modules_context_and_variables() {
    let lib = "module namespace l = 'urn:l';
declare variable $l:limit external;
declare variable $l:twice := $l:limit * 2;
declare function l:items($doc) { $doc//item[@n <= $l:limit]/string() };";
    let modules = [("/q/l.xqm", lib)];
    let mut o = options(&modules);
    o.variables = vec![Variable { name: "Q{urn:l}limit".into(), value: ParamValue::Number("2".into()) }];
    let doc = "<shop><item n='3'>pear</item><item n='1'>apple</item><item n='2'>fig</item></shop>";
    let q = "import module namespace l = 'urn:l' at 'l.xqm'; (l:items(.), $l:twice)";
    assert_eq!(evaluate(q, Some(doc), &o).expect("runs").serialized.as_deref(), Some("apple fig 4"));
    // the external variable named with the import's prefix
    o.variables = vec![Variable { name: "l:limit".into(), value: ParamValue::Number("1".into()) }];
    assert_eq!(evaluate(q, Some(doc), &o).expect("runs").serialized.as_deref(), Some("apple 2"));
    // a library's own static context: its default element namespace and its prefixes, not the main module's
    let ns = "module namespace k = 'urn:k'; declare default element namespace 'urn:e'; declare function k:make() { <e/> };";
    let q = "import module namespace k = 'urn:k' at 'k.xqm'; namespace-uri(k:make())";
    assert_eq!(run(q, &[("/q/k.xqm", ns)]), "urn:e");
}

#[test]
fn an_updating_query_may_import_modules_and_a_module_may_not_update() {
    let lib = "module namespace l = 'urn:l'; declare function l:name() { 'renamed' };";
    let q = "import module namespace l = 'urn:l' at 'l.xqm'; rename node /r/a as l:name()";
    let o = options(&[("/q/l.xqm", lib)]);
    let done = update(q, Some("<r><a/></r>"), &o).expect("an update");
    assert_eq!(done.text.as_deref(), Some("<r><renamed/></r>"));
    let updating = "module namespace l = 'urn:l'; declare updating function l:del($n) { delete node $n };";
    let q = "import module namespace l = 'urn:l' at 'l.xqm'; l:del(/r/a)";
    let e = update(q, Some("<r><a/></r>"), &options(&[("/q/l.xqm", updating)])).expect_err("refused");
    assert_eq!(e.code, "XMLC0005");
}

#[test]
fn by_namespace_a_module_is_found_without_a_hint() {
    let memory = MemoryModules {
        modules: vec![source("/lib/math.xqm", MATH)],
        by_namespace: vec![("urn:math".to_owned(), "/lib/math.xqm".to_owned())],
        resources: Vec::new(),
    };
    let o = Options { modules: Some(Modules(Arc::new(memory))), ..Options::default() };
    assert_eq!(evaluate("import module namespace m = 'urn:math'; m:add(1, 1)", None, &o).expect("found").result.count, 1);
}
