//! XQuery Update Facility 3.0: evaluation to a pending update list, each update primitive applied to the tree (§8.1, §8.2.3), the
//! dynamic errors with their codes, and `copy … modify … return` / `transform with` on copies in memory (§5.6, §5.7).

use xmlcraft_xquery::{Options, Serialization, UpdateKind, evaluate, update_tree};

/// The document after the query's updates, as the engine writes it.
fn after(query: &str, doc: &str) -> String {
    match update_tree(query, Some(doc), &Options::default()) {
        Ok((_, Some(text))) => text,
        Ok((_, None)) => panic!("{query:?}: no document"),
        Err(e) => panic!("{query:?} failed: {} {}", e.code, e.message),
    }
}

fn error(query: &str, doc: &str) -> String {
    match update_tree(query, Some(doc), &Options::default()) {
        Ok((_, t)) => panic!("{query:?} should fail, gave {t:?}"),
        Err(e) => e.code,
    }
}

/// A simple query's result serialized as XML.
fn run(query: &str, doc: Option<&str>) -> String {
    let o = Options { serialize: Some(Serialization::Xml), ..Options::default() };
    match evaluate(query, doc, &o) {
        Ok(r) => r.serialized.unwrap_or_default(),
        Err(e) => panic!("{query:?} failed: {} {}", e.code, e.message),
    }
}

fn run_error(query: &str, doc: Option<&str>) -> String {
    match evaluate(query, doc, &Options::default()) {
        Ok(r) => panic!("{query:?} should fail, gave {:?}", r.result),
        Err(e) => e.code,
    }
}

const DOC: &str = "<r><a x=\"1\">one</a><b/><!--c--><?p d?></r>";

#[test]
fn inserts_put_nodes_where_they_say() {
    assert_eq!(after("insert node <n/> into /r/b", DOC), "<r><a x=\"1\">one</a><b><n/></b><!--c--><?p d?></r>");
    assert_eq!(after("insert node <n/> as first into /r", DOC), "<r><n/><a x=\"1\">one</a><b/><!--c--><?p d?></r>");
    assert_eq!(after("insert node <n/> as last into /r", DOC), "<r><a x=\"1\">one</a><b/><!--c--><?p d?><n/></r>");
    assert_eq!(after("insert nodes (<n/>, <m/>) before /r/b", DOC), "<r><a x=\"1\">one</a><n/><m/><b/><!--c--><?p d?></r>");
    assert_eq!(after("insert node <n/> after /r/a", DOC), "<r><a x=\"1\">one</a><n/><b/><!--c--><?p d?></r>");
    // values become text, attributes go to the element (§5.1 step 1, 6)
    assert_eq!(after("insert nodes (attribute y {2}, 'v', 3) into /r/b", DOC), "<r><a x=\"1\">one</a><b y=\"2\">v 3</b><!--c--><?p d?></r>");
    assert_eq!(after("insert node attribute y {2} before /r/b", DOC), "<r y=\"2\"><a x=\"1\">one</a><b/><!--c--><?p d?></r>");
    // a document node is inserted as its children
    assert_eq!(after("insert node document { <n/> } into /r/b", DOC), "<r><a x=\"1\">one</a><b><n/></b><!--c--><?p d?></r>");
    // adjacent text is merged (§8.2.3 rule 3)
    assert_eq!(after("insert node 'more' after /r/a/text()", DOC), "<r><a x=\"1\">onemore</a><b/><!--c--><?p d?></r>");
}

#[test]
fn delete_replace_and_rename_change_what_they_say() {
    assert_eq!(after("delete node /r/a", DOC), "<r><b/><!--c--><?p d?></r>");
    assert_eq!(after("delete nodes (/r/a/@x, /r/comment())", DOC), "<r><a>one</a><b/><?p d?></r>");
    // (Deleting neighbours leaves their white space adjacent: it was merged with nodes the tree had freed, a panic.)
    assert_eq!(after("delete nodes (/r/a, /r/b)", "<r>\n  <a/>\n  <b/>\n</r>"), "<r>\n  \n  \n</r>");
    // a replaced attribute that is also deleted is replaced (replaceNode is step c, delete step e)
    assert_eq!(after("delete node /r/a/@x, replace node /r/a/@x with attribute q {'w'}", DOC), "<r><a q=\"w\">one</a><b/><!--c--><?p d?></r>");
    assert_eq!(after("delete node /r/a, delete node /r/a", DOC), "<r><b/><!--c--><?p d?></r>", "two deletes of one node are no error");
    assert_eq!(after("replace node /r/b with (<c/>, <d/>)", DOC), "<r><a x=\"1\">one</a><c/><d/><!--c--><?p d?></r>");
    assert_eq!(after("replace node /r/a/@x with (attribute y {1}, attribute z {2})", DOC), "<r><a y=\"1\" z=\"2\">one</a><b/><!--c--><?p d?></r>");
    assert_eq!(after("replace value of node /r/a with 'two'", DOC), "<r><a x=\"1\">two</a><b/><!--c--><?p d?></r>");
    assert_eq!(after("replace value of node /r/a with ()", DOC), "<r><a x=\"1\"/><b/><!--c--><?p d?></r>");
    assert_eq!(after("replace value of node /r/a/@x with (1, 2)", DOC), "<r><a x=\"1 2\">one</a><b/><!--c--><?p d?></r>");
    assert_eq!(after("replace value of node /r/comment() with 'k'", DOC), "<r><a x=\"1\">one</a><b/><!--k--><?p d?></r>");
    assert_eq!(after("replace value of node /r/processing-instruction() with 'e'", DOC), "<r><a x=\"1\">one</a><b/><!--c--><?p e?></r>");
    assert_eq!(after("replace value of node /r/a/text() with 'uno'", DOC), "<r><a x=\"1\">uno</a><b/><!--c--><?p d?></r>");
    assert_eq!(after("rename node /r/a as 'z'", DOC), "<r><z x=\"1\">one</z><b/><!--c--><?p d?></r>");
    assert_eq!(after("rename node /r/a/@x as 'w'", DOC), "<r><a w=\"1\">one</a><b/><!--c--><?p d?></r>");
    assert_eq!(after("rename node /r/processing-instruction() as 'q'", DOC), "<r><a x=\"1\">one</a><b/><!--c--><?q d?></r>");
    assert_eq!(
        after("declare namespace n = 'urn:n'; rename node /r/b as 'n:b'", DOC),
        "<r><a x=\"1\">one</a><n:b xmlns:n=\"urn:n\"/><!--c--><?p d?></r>"
    );
}

#[test]
fn the_order_of_application_is_the_specifications() {
    // replace value of an element wins over changes to its children (§5.8 rule 5)
    assert_eq!(after("replace node /r/a/text() with <x/>, replace value of node /r/a with 'v'", DOC), "<r><a x=\"1\">v</a><b/><!--c--><?p d?></r>");
    // nodes inserted before or after a deleted node stay (insertBefore is applied before delete)
    assert_eq!(after("insert node <n/> before /r/b, delete node /r/b", DOC), "<r><a x=\"1\">one</a><n/><!--c--><?p d?></r>");
    // a renamed node that is then deleted is gone; inserts into a replaced node go with it
    assert_eq!(after("rename node /r/b as 'k', delete node /r/b", DOC), "<r><a x=\"1\">one</a><!--c--><?p d?></r>");
    assert_eq!(after("insert node <n/> into /r/b, replace node /r/b with <k/>", DOC), "<r><a x=\"1\">one</a><k/><!--c--><?p d?></r>");
    // into, then as first and as last around it
    assert_eq!(
        after("insert node <i/> into /r/b, insert node <f/> as first into /r/b, insert node <l/> as last into /r/b", DOC),
        "<r><a x=\"1\">one</a><b><f/><i/><l/></b><!--c--><?p d?></r>"
    );
    // the query sees the document as it was (one snapshot)
    assert_eq!(
        after("for $x in /r/* return (delete node $x, insert node element { name($x) || '2' } {} into /r)", DOC),
        "<r><!--c--><?p d?><a2/><b2/></r>"
    );
}

#[test]
fn flwor_conditionals_try_and_functions_carry_updates() {
    assert_eq!(after("for $e in /r/* return rename node $e as upper-case(name($e))", DOC), "<r><A x=\"1\">one</A><B/><!--c--><?p d?></r>");
    assert_eq!(after("if (/r/b) then delete node /r/b else ()", DOC), "<r><a x=\"1\">one</a><!--c--><?p d?></r>");
    assert_eq!(after("switch (count(/r/*)) case 2 return delete node /r/a default return ()", DOC), "<r><b/><!--c--><?p d?></r>");
    assert_eq!(after("typeswitch (/r/a) case element(a) return delete node /r/a default return ()", DOC), "<r><b/><!--c--><?p d?></r>");
    assert_eq!(
        after("declare updating function local:mark($e, $v as xs:string) { insert node attribute m {$v} into $e }; local:mark(/r/b, 'y')", DOC),
        "<r><a x=\"1\">one</a><b m=\"y\"/><!--c--><?p d?></r>"
    );
    // an error inside try drops that try's updates; the catch's updates count
    assert_eq!(after("try { delete node /r/a, error() } catch * { delete node /r/b }", DOC), "<r><a x=\"1\">one</a><!--c--><?p d?></r>");
    // the compatibility check of a try body can be caught (§7.5)
    assert_eq!(
        after("try { rename node /r/a as 'x', rename node /r/a as 'y' } catch err:XUDY0015 { delete node /r/b }", DOC),
        "<r><a x=\"1\">one</a><!--c--><?p d?></r>"
    );
    // a value and updates together (§7.6)
    let (u, _) = update_tree("(1, delete node /r/b, 2)", Some(DOC), &Options::default()).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(u.result.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["1", "2"]);
    assert_eq!(u.updates.len(), 1);
    assert_eq!(u.updates.first().map(|i| i.kind), Some(UpdateKind::Delete));
    assert_eq!(u.updates.first().and_then(|i| i.target.path.clone()).as_deref(), Some("/r[1]/b[1]"));
    assert!(u.updates.first().is_some_and(|i| i.in_document));
    // an updating function's declared type checks its value
    assert_eq!(error("declare updating function local:f($r) as xs:integer { ('a', delete node $r/b) }; local:f(/r)", DOC), "XPTY0004");
    // invoke updating calls a (simple) function item
    assert_eq!(
        after("let $f := function($x) { $x } return (invoke updating $f(1), delete node /r/b)", DOC),
        "<r><a x=\"1\">one</a><!--c--><?p d?></r>"
    );
}

#[test]
fn target_and_content_errors_have_their_codes() {
    assert_eq!(error("insert node <n/> into ()", DOC), "XUDY0027");
    assert_eq!(error("insert node <n/> into /r/*", DOC), "XUTY0005");
    assert_eq!(error("insert node <n/> into /r/a/@x", DOC), "XUTY0005");
    assert_eq!(error("insert node <n/> before /r/a/@x", DOC), "XUTY0006");
    assert_eq!(error("insert node <n/> before /", DOC), "XUTY0006");
    assert_eq!(error("insert node <n/> before <x/>", DOC), "XUDY0029");
    assert_eq!(error("insert node attribute y {1} into /", DOC), "XUTY0022");
    assert_eq!(error("insert node attribute y {1} before /r", DOC), "XUDY0030");
    assert_eq!(error("insert nodes (<n/>, attribute y {1}) into /r", DOC), "XUTY0004");
    assert_eq!(error("delete node 1", DOC), "XUTY0007");
    assert_eq!(error("replace node () with <x/>", DOC), "XUDY0027");
    assert_eq!(error("replace node /r/* with <x/>", DOC), "XUTY0008");
    assert_eq!(error("replace node (/) with <x/>", DOC), "XUTY0008");
    assert_eq!(error("replace node <x/> with <y/>", DOC), "XUDY0009");
    assert_eq!(error("replace node /r/a with attribute y {1}", DOC), "XUTY0010");
    assert_eq!(error("replace node /r/a/@x with <y/>", DOC), "XUTY0011");
    assert_eq!(error("replace value of node /r/* with 1", DOC), "XUTY0008");
    assert_eq!(error("replace value of node /r/comment() with 'a--b'", DOC), "XQDY0072");
    assert_eq!(error("replace value of node /r/processing-instruction() with '?>'", DOC), "XQDY0026");
    assert_eq!(error("rename node () as 'x'", DOC), "XUDY0027");
    assert_eq!(error("rename node /r/comment() as 'x'", DOC), "XUTY0012");
    assert_eq!(error("rename node /r/a as 'p:x'", DOC), "XQDY0074");
}

#[test]
fn incompatible_updates_have_their_codes() {
    assert_eq!(error("rename node /r/a as 'x', rename node /r/a as 'y'", DOC), "XUDY0015");
    assert_eq!(error("replace node /r/a with <x/>, replace node /r/a with <y/>", DOC), "XUDY0016");
    assert_eq!(error("replace value of node /r/a with 1, replace value of node /r/a with 2", DOC), "XUDY0017");
    assert_eq!(error("replace value of node /r/a/@x with 1, replace value of node /r/a/@x with 2", DOC), "XUDY0017");
    // namespace bindings: against the element's (XUDY0023) and against each other (XUDY0024)
    let ns = "<r xmlns:p='urn:one'><a/></r>";
    assert_eq!(error("declare namespace p = 'urn:two'; rename node /r/a as 'p:a'", ns), "XUDY0023");
    // (an attribute's name against the bindings in scope of its element)
    assert_eq!(error("rename node /r/a/@x as QName('urn:two', 'p:x')", "<r xmlns:p='urn:one'><a x='1'/></r>"), "XUDY0023");
    assert_eq!(error("declare namespace p = 'urn:two'; rename node /r as 'p:r'", ns), "XUDY0023");
    let nsa = "<r><a x='1'/></r>";
    assert_eq!(
        error(
            "declare namespace q = 'urn:x'; declare namespace q2 = 'urn:y'; rename node /r/a as 'q:a', rename node /r/a/@x as QName('urn:y', 'q:x')",
            nsa
        ),
        "XUDY0024"
    );
    // The engine does not keep the prefix of a constructed attribute's name: an inserted attribute in a namespace gets a prefix
    // that is free on the element (so it cannot conflict), not XUDY0023.
    assert_eq!(
        after("declare namespace p = 'urn:two'; insert node attribute p:x {1} into /r/a", ns),
        "<r xmlns:p=\"urn:one\" xmlns:n0=\"urn:two\"><a n0:x=\"1\"/></r>"
    );
    // two attributes of one name at the end (XUDY0021)
    assert_eq!(error("insert node attribute x {2} into /r/a", DOC), "XUDY0021");
    assert_eq!(error("rename node /r/a/@x as 'y', insert node attribute y {2} into /r/a", DOC), "XUDY0021");
    // … but a deleted or renamed one makes room
    assert_eq!(after("delete node /r/a/@x, insert node attribute x {2} into /r/a", DOC), "<r><a x=\"2\">one</a><b/><!--c--><?p d?></r>");
    // whatever step frees the name: a delete after the replacement that takes it, renames that swap names, a rename and a
    // replacement, a replacement and an insertion
    let two = "<r><a x='1' y='2'/></r>";
    assert_eq!(after("replace node /r/a/@x with attribute y {3}, delete node /r/a/@y", two), "<r><a y=\"3\"/></r>");
    assert_eq!(after("rename node /r/a/@x as 'y', rename node /r/a/@y as 'x'", two), "<r><a y=\"1\" x=\"2\"/></r>");
    assert_eq!(after("replace node /r/a/@y with attribute x {3}, rename node /r/a/@x as 'z'", two), "<r><a z=\"1\" x=\"3\"/></r>");
    assert_eq!(after("insert node attribute x {3} into /r/a, replace node /r/a/@x with attribute w {4}", two), "<r><a y=\"2\" x=\"3\" w=\"4\"/></r>");
}

#[test]
fn copy_modify_changes_copies_only() {
    assert_eq!(run("copy $c := /r/a modify (rename node $c as 'z', replace value of node $c/@x with 9) return $c", Some(DOC)), "<z x=\"9\">one</z>");
    // the original is unchanged
    assert_eq!(run("let $o := /r/a return (copy $c := $o modify delete node $c/@x return $c, $o)", Some(DOC)), "<a>one</a><a x=\"1\">one</a>");
    // several copies, the later ones may use the earlier
    assert_eq!(
        run("copy $a := <a><x/></a>, $b := $a/x modify (insert node <y/> into $a, rename node $b as 'w') return ($a, $b)", None),
        "<a><x/><y/></a><w/>"
    );
    // transform with
    assert_eq!(run("/r/a transform with { delete node @x, insert node <k/> into . }", Some(DOC)), "<a>one<k/></a>");
    assert_eq!(run("/r/b transform with {}", Some(DOC)), "<b/>");
    // the copies have their own identity; the modified copy is a new tree
    assert_eq!(run("copy $c := /r modify delete node $c/a return ($c/b is /r/b, count($c/*))", Some(DOC)), "false 1");
    assert_eq!(
        run("for $i in 1 to 3 return copy $c := <n/> modify insert node attribute i {$i} into $c return $c", None),
        "<n i=\"1\"/><n i=\"2\"/><n i=\"3\"/>"
    );
    // document order works in the modified copy
    assert_eq!(run("copy $c := <r><a/><b/></r> modify insert node <z/> as first into $c return string-join($c/* ! name(), ',')", None), "z,a,b");
    // errors
    assert_eq!(run_error("copy $c := (/r/a, /r/b) modify () return $c", Some(DOC)), "XUTY0013");
    assert_eq!(run_error("copy $c := 1 modify () return $c", Some(DOC)), "XUTY0013");
    assert_eq!(run_error("copy $c := /r/a modify delete node /r/b return $c", Some(DOC)), "XUDY0014");
    // a node without a parent is left out of a delete (§5.2 step 2): no primitive, so no XUDY0014 either
    assert_eq!(run("copy $c := <a/> modify delete node <x/> return $c", None), "<a/>");
    assert_eq!(run_error("copy $c := /r/a modify (rename node $c as 'p', rename node $c as 'q') return $c", Some(DOC)), "XUDY0015");
    // a copy-modify whose return clause is updating is updating
    assert_eq!(
        after("copy $c := /r/a modify () return insert node $c into /r/b", DOC),
        "<r><a x=\"1\">one</a><b><a x=\"1\">one</a></b><!--c--><?p d?></r>"
    );
}

#[test]
fn an_updating_query_is_not_run_as_a_simple_one_and_back() {
    assert_eq!(run_error("delete node /r/a", Some(DOC)), "XMLC0007");
    // the rewriter's functions cannot be called by a query
    assert_eq!(
        run_error(
            "declare namespace i = 'http://xmlcraft.org/ns/xquery-internal'; copy $c := <a/> modify i:upd-apply([(), ()], /r) return $c",
            Some(DOC)
        ),
        "XPST0017"
    );
    assert_eq!(run_error("declare namespace i = 'http://xmlcraft.org/ns/xquery-internal'; i:upd-copy#1", Some(DOC)), "XPST0017");
    // … nor by one that uses nothing else of the Update Facility
    let i = "declare namespace i = 'http://xmlcraft.org/ns/xquery-internal'; ";
    assert_eq!(run_error(&format!("{i}i:upd-name('a', 'element')"), Some(DOC)), "XPST0017");
    assert_eq!(run_error(&format!("{i}declare function i:upd-join($x) {{ $x }}; i:upd-join(1)"), Some(DOC)), "XPST0017");
    assert_eq!(run_error(&format!("{i}i:upd-prim#5"), Some(DOC)), "XPST0017");
    // … in any form of call: an arrow, a partial application, a reference called at once, with or without an update beside
    for q in ["1 => i:upd-copy()", "i:upd-copy(?)", "i:upd-copy#1(1)", "i:upd-copy(?)(1)"] {
        assert_eq!(run_error(&format!("{i}{q}"), Some(DOC)), "XPST0017", "{q}");
        assert_eq!(run_error(&format!("{i}copy $c := <a/> modify () return {q}"), Some(DOC)), "XPST0017", "{q} beside an update");
    }
    // … and none is found by name at run time
    for q in [
        "function-lookup(QName('http://xmlcraft.org/ns/xquery-internal', 'upd-copy'), 1)",
        "function-lookup(QName('http://xmlcraft.org/ns/xquery-internal', 'upd-apply'), 2)",
    ] {
        assert_eq!(run(&format!("{q} => empty()"), Some(DOC)), "true", "{q}");
        assert_eq!(run(&format!("copy $c := <a/> modify () return {q} => empty()"), Some(DOC)), "true", "{q} beside an update");
    }
    match update_tree("1 + 1", Some(DOC), &Options::default()) {
        Err(e) => assert_eq!(e.code, "XMLC0008"),
        Ok(_) => panic!("a simple query has no updates"),
    }
    // updates to nodes the query built change no document
    let (u, t) = update_tree("insert node <a/> into <b/>", Some(DOC), &Options::default()).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(u.updates.len(), 1);
    assert!(u.updates.iter().all(|i| !i.in_document));
    assert_eq!(t.as_deref(), Some(DOC));
}

#[test]
fn the_rewriting_names_no_variable_a_query_can_name() {
    // Every name a query can write, in any namespace, is its own: the temporaries of the rewriting cannot be written.
    for ns in ["http://xmlcraft.org/ns/xquery-update-internal", "urn:u", ""] {
        let q = format!(
            "declare namespace x = '{ns}'; for $x:u1 in 'user' let $x:u2 := 'two' return (insert node <n/> into /r/b, \
             insert node attribute v {{$x:u1}} into /r/b, insert node attribute w {{$x:u2}} into /r/b, delete node /r/a)"
        );
        let q = if ns.is_empty() { q.replace("declare namespace x = ''; ", "").replace("$x:", "$") } else { q };
        assert_eq!(after(&q, DOC), "<r><b v=\"user\" w=\"two\"><n/></b><!--c--><?p d?></r>", "{q}");
        // (inside a transform's body, where the rewriting binds the copy and the changes)
        let t = format!(
            "declare namespace x = '{ns}'; let $x:u1 := 'one' let $x:u2 := 'two' return \
             <a/> transform with {{ insert node (attribute v {{$x:u1}}, attribute w {{$x:u2}}) into . }}"
        );
        let t = if ns.is_empty() { t.replace("declare namespace x = ''; ", "").replace("$x:", "$") } else { t };
        assert_eq!(run(&t, None), "<a v=\"one\" w=\"two\"/>", "{t}");
    }
}
