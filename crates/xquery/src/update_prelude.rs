//! The functions the rewritten updating expressions call ([`crate::update`]), written in XQuery and compiled (with the rest of the
//! prelude) only for queries that use the Update Facility. Each basic updating expression is one function that checks its operands
//! as XQuery Update Facility 3.0 §5 says, in the order it says, and returns a pair `[(), primitives]`; a primitive is an array
//! `[kind, target, nodes, string, (local name, namespace, prefix)]` that [`crate::pul`] reads.

/// The functions, in the prelude's module (`xqi`).
pub(crate) const UPDATE_FUNCTIONS: &str = r#"
(: Pairs: [value, pending update list]. :)
declare function xqi:upd-join($pairs as array(*)*) as array(*) {
  [for $p in $pairs return $p(1), for $p in $pairs return $p(2)]
};

declare function xqi:upd-prim($kind as xs:string, $t as node(), $nodes as node()*, $s as xs:string?, $n as xs:QName?) as array(*) {
  [$kind, $t, $nodes, $s,
   if (empty($n)) then ()
   else (local-name-from-QName($n), string(namespace-uri-from-QName($n)), string(prefix-from-QName($n)))]
};

(: §5.1 step 1, §5.3.1 step 1: the operand as the content of an element constructor (XQuery 3.1 §3.9.1.3 rule 1e: values
   become text, nodes are copied, a document node becomes its children); its attributes, then the other nodes. :)
declare function xqi:upd-content($src as item()*) as node()* {
  let $w := element xqi:w { $src }
  return ($w/@*, $w/node())
};

(: §5.1 :)
declare function xqi:upd-insert($src as item()*, $pos as xs:string, $t as item()*) as array(*) {
  let $nodes := try { xqi:upd-content($src) } catch err:XQTY0024 {
    xqi:raise('XUTY0004', 'an attribute follows a node that is not an attribute in the nodes to insert')
  }
  let $alist := $nodes[. instance of attribute()]
  let $clist := $nodes[not(. instance of attribute())]
  return
    if (empty($t)) then xqi:raise('XUDY0027', 'the target of the insert expression is empty')
    else if ($pos = ('into', 'first', 'last')) then (
      if (count($t) ne 1 or not($t[1] instance of element() or $t[1] instance of document-node()))
      then xqi:raise('XUTY0005', 'the target of insert … into is not a single element or document node')
      else if (exists($alist) and not($t[1] instance of element()))
      then xqi:raise('XUTY0022', 'attributes cannot be inserted into a document node')
      else [(), (
        if (exists($alist)) then xqi:upd-prim('insertAttributes', $t, $alist, (), ()) else (),
        if (exists($clist))
        then xqi:upd-prim(if ($pos eq 'first') then 'insertFirst' else if ($pos eq 'last') then 'insertLast' else 'insertInto',
                          $t, $clist, (), ())
        else ())]
    ) else (
      if (count($t) ne 1 or not($t[1] instance of element() or $t[1] instance of text() or $t[1] instance of comment()
                                 or $t[1] instance of processing-instruction()))
      then xqi:raise('XUTY0006', 'the target of insert before or after is not a single element, text, comment or processing instruction')
      else if (empty($t[1]/..)) then xqi:raise('XUDY0029', 'the target of insert before or after has no parent')
      else if (exists($alist) and not($t[1]/.. instance of element()))
      then xqi:raise('XUDY0030', 'attributes cannot be inserted before or after a child of a document node')
      else [(), (
        if (exists($alist)) then xqi:upd-prim('insertAttributes', $t[1]/.., $alist, (), ()) else (),
        if (exists($clist)) then xqi:upd-prim(if ($pos eq 'before') then 'insertBefore' else 'insertAfter', $t, $clist, (), ())
        else ())]
    )
};

(: §5.2 :)
declare function xqi:upd-delete($t as item()*) as array(*) {
  if (some $i in $t satisfies not($i instance of node()))
  then xqi:raise('XUTY0007', 'the target of a delete expression is not a sequence of nodes')
  else [(), for $n in $t where exists($n/..) return xqi:upd-prim('delete', $n, (), (), ())]
};

declare function xqi:upd-one-target($t as item()*) as xs:boolean {
  count($t) eq 1 and ($t[1] instance of element() or $t[1] instance of attribute() or $t[1] instance of text()
                      or $t[1] instance of comment() or $t[1] instance of processing-instruction())
};

(: §5.3.1 :)
declare function xqi:upd-replace($t as item()*, $with as item()*) as array(*) {
  let $r := try { xqi:upd-content($with) } catch err:XQTY0024 {
    if ($t[1] instance of attribute())
    then xqi:raise('XUTY0011', 'an attribute can only be replaced by attributes')
    else xqi:raise('XUTY0010', 'the replacement of a node that is not an attribute contains an attribute')
  }
  return
    if (empty($t)) then xqi:raise('XUDY0027', 'the target of the replace expression is empty')
    else if (not(xqi:upd-one-target($t)))
    then xqi:raise('XUTY0008', 'the target of replace is not a single element, attribute, text, comment or processing instruction')
    else if (empty($t[1]/..)) then xqi:raise('XUDY0009', 'the target of replace node has no parent')
    else if (not($t[1] instance of attribute()) and exists($r[. instance of attribute()]))
    then xqi:raise('XUTY0010', 'the replacement of a node that is not an attribute contains an attribute')
    else if ($t[1] instance of attribute() and exists($r[not(. instance of attribute())]))
    then xqi:raise('XUTY0011', 'an attribute can only be replaced by attributes')
    else [(), xqi:upd-prim('replaceNode', $t, $r, (), ())]
};

(: §5.3.2: $text is the new value as a text node constructor made it. :)
declare function xqi:upd-replace-value($t as item()*, $text as text()?) as array(*) {
  if (empty($t)) then xqi:raise('XUDY0027', 'the target of the replace expression is empty')
  else if (not(xqi:upd-one-target($t)))
  then xqi:raise('XUTY0008', 'the target of replace is not a single element, attribute, text, comment or processing instruction')
  else if ($t[1] instance of element()) then [(), xqi:upd-prim('replaceElementContent', $t, (), string($text), ())]
  else
    let $s := string($text)
    return
      if ($t[1] instance of comment() and (contains($s, '--') or ends-with($s, '-')))
      then xqi:raise('XQDY0072', 'a comment cannot contain -- or end with -')
      else if ($t[1] instance of processing-instruction() and contains($s, '?>'))
      then xqi:raise('XQDY0026', 'a processing instruction cannot contain ?>')
      else [(), xqi:upd-prim('replaceValue', $t, (), $s, ())]
};

(: §5.4 step 3: the new name as the constructor for the target's kind would take it ($e and $a resolve it, $p builds a
   processing instruction). :)
declare function xqi:upd-new-name($t as item()*, $e as function(*), $a as function(*), $p as function(*)) as xs:QName? {
  if (count($t) ne 1) then ()
  else if ($t[1] instance of element()) then $e()
  else if ($t[1] instance of attribute()) then $a()
  else if ($t[1] instance of processing-instruction()) then QName('', local-name($p()))
  else ()
};

declare function xqi:upd-rename($t as item()*, $n as xs:QName?) as array(*) {
  if (empty($t)) then xqi:raise('XUDY0027', 'the target of the rename expression is empty')
  else if (count($t) ne 1 or not($t[1] instance of element() or $t[1] instance of attribute()
                                 or $t[1] instance of processing-instruction()))
  then xqi:raise('XUTY0012', 'the target of rename is not a single element, attribute or processing instruction')
  else [(), xqi:upd-prim('rename', $t, (), (), $n)]
};

(: §5.6 step 1 :)
declare function xqi:upd-copy($n as item()*) as node()* {
  if (count($n) ne 1 or not($n[1] instance of node()))
  then xqi:raise('XUTY0013', 'the source of a copy clause is not a single node')
  else fn:xmlcraft-host('copy', [$n])
};

(: §5.6 steps 2 and 3: the modify clause's list applied to the copies; the copies, modified (as new nodes). :)
declare function xqi:upd-apply($m as array(*), $copies as node()*) as node()* {
  fn:xmlcraft-host('apply', [$m(2), $copies])
};

(: §7.5: the compatibility check of a try body's list. :)
declare function xqi:upd-check($p as array(*)) as array(*) {
  (fn:xmlcraft-host('check', [$p(2)]), $p)
};
"#;
