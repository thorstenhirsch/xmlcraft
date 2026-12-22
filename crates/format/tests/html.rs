//! Indenting HTML: what is written, what is left alone, and that a browser would show the same.

use xmlcraft_format::html::{pretty_print, pretty_print_settled};
use xmlcraft_format::{Edit, FormatError, FormatOptions};

fn apply(text: &str, edits: &[Edit]) -> String {
    let mut out = text.to_owned();
    for edit in edits.iter().rev() {
        out.replace_range(edit.range.clone(), &edit.text);
    }
    out
}

fn formatted(text: &str) -> String {
    let out = apply(text, &pretty_print_settled(text, &FormatOptions::default()).unwrap_or_else(|e| panic!("{text:?}: {e}")));
    assert_eq!(pretty_print_settled(&out, &FormatOptions::default()).expect("still HTML"), [], "a second time changes nothing: {out:?}");
    out
}

#[test]
fn blocks_go_on_their_own_lines_and_what_they_hold_stays_on_theirs() {
    assert_eq!(
        formatted(
            "<!DOCTYPE html><html><head><meta charset=utf-8><title> A  page </title></head><body><h1>T</h1><ul><li><a href=x>one</a> <b>two</b></li><li>three</li></ul><p>Some <em>text</em>.</p></body></html>"
        ),
        "<!DOCTYPE html>\n<html>\n  <head>\n    <meta charset=utf-8>\n    <title> A  page </title>\n  </head>\n  <body>\n    <h1>T</h1>\n    <ul>\n      <li><a href=x>one</a> <b>two</b></li>\n      <li>three</li>\n    </ul>\n    <p>Some <em>text</em>.</p>\n  </body>\n</html>"
    );
}

#[test]
fn white_space_that_shows_is_neither_made_nor_taken_away() {
    for text in
        ["<p>a<b>b</b><i>c</i> <span> d </span>e<br>f</p>", "<span><em>x</em></span><a href=y>z</a>", "<p><img src=a alt=b><img src=c alt=d></p>"]
    {
        assert_eq!(formatted(text), text);
    }
    // A block inside an inline element: only beside the block.
    assert_eq!(formatted("<a href=x><div>y</div><b>z</b></a>w"), "<a href=x>\n  <div>y</div>\n  <b>z</b></a>w");
}

#[test]
fn lines_that_are_broken_already_are_indented_anew_and_one_blank_line_is_kept() {
    assert_eq!(
        formatted("<div>\n\n\n\n        <p>first\n<b>x</b>\n            </p>\n<!-- note -->\n  </div>\n"),
        "<div>\n\n  <p>first\n    <b>x</b>\n  </p>\n  <!-- note -->\n</div>\n"
    );
    // End tags left out: the next item still starts its own line.
    assert_eq!(formatted("<ul><li>a<li>b</ul>"), "<ul>\n  <li>a\n  <li>b\n</ul>");
    assert_eq!(formatted("<table><tr><td>1<td>2</table>"), "<table>\n  <tr>\n    <td>1\n    <td>2\n</table>");
}

#[test]
fn what_keeps_its_white_space_is_not_touched() {
    for inside in [
        "<pre>\n  a\n     <b> b </b>\n</pre>",
        "<textarea>\n x \n</textarea>",
        "<script>\nif (a <  b) {\n}\n</script>",
        "<style>\np  {}\n</style>",
        "<svg>\n   <g> <path/> </g>\n</svg>",
        "<div style=\"white-space: pre\">\n  <p> a </p>\n</div>",
    ] {
        let out = formatted(&format!("<body><div>{inside}</div></body>"));
        assert!(out.contains(inside), "{inside:?} in {out:?}");
    }
}

#[test]
fn a_tree_in_doubt_is_refused_and_the_line_ending_is_the_documents() {
    for text in ["<div><span></div>", "<p>x</b></p>", "<div", "<!-- x", "a</br>b", "<div><section>x"] {
        assert!(matches!(pretty_print(text, &FormatOptions::default()), Err(FormatError::NotWellFormed { .. })), "{text:?}");
    }
    assert_eq!(formatted("<div>\r\n<p>x</p></div>\r\n"), "<div>\r\n  <p>x</p>\r\n</div>\r\n");
    assert_eq!(formatted(""), "");
    assert_eq!(formatted("just text"), "just text");
}

#[test]
fn many_elements_of_raw_text_are_read_quickly() {
    let text = "<script></script>".repeat(150_000);
    let start = std::time::Instant::now();
    assert!(pretty_print(&text, &FormatOptions::default()).is_ok());
    assert!(start.elapsed() < std::time::Duration::from_secs(20), "{:?}", start.elapsed());
}

/// The characters that are not white space, and before which of them there is some.
fn shape(text: &str) -> (Vec<char>, Vec<bool>) {
    let (mut shown, mut spaced, mut space) = (Vec::new(), Vec::new(), false);
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\r' | '\n') {
            space = true;
        } else {
            shown.push(c);
            spaced.push(space);
            space = false;
        }
    }
    (shown, spaced)
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(512))]

    #[test]
    fn whatever_the_markup_only_white_space_is_added_or_re_indented(
        pieces in proptest::collection::vec(proptest::sample::select(&[
            "<div>", "</div>", "<p>", "</p>", "<span>", "</span>", "<ul>", "<li>", "</li>", "</ul>", "<br>", "<hr>", "<pre>", "</pre>",
            "<table>", "<tr>", "<td>", "</table>", "<a>", "</a>", "<!-- c -->", "<!DOCTYPE html>", "<script>", "</script>", "<svg/>",
            "<head>", "<meta>", "<body>", "text", "é", " ", "\n", "\r\n", "\t", "\n\n\n", "<", ">", "&amp;",
        ][..]), 0..40),
    ) {
        let text = pieces.concat();
        if let Ok(edits) = pretty_print_settled(&text, &FormatOptions::default()) {
            let out = apply(&text, &edits);
            let ((before, spaced_before), (after, spaced_after)) = (shape(&text), shape(&out));
            proptest::prop_assert_eq!(before, after, "{:?}", &out);
            for (i, was) in spaced_before.iter().enumerate() {
                proptest::prop_assert!(!was || spaced_after.get(i) == Some(&true), "white space was taken away: {:?} → {:?}", &text, &out);
            }
            proptest::prop_assert_eq!(pretty_print_settled(&out, &FormatOptions::default()), Ok(Vec::new()), "{:?} → {:?}", &text, &out);
        }
    }
}
