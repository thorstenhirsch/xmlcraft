//! A text read in pieces is read as a whole one: the same events and the same diagnostics, whatever the pieces.

use proptest::prelude::*;
use xmlcraft_syntax::{Events, Limits, PieceReader, PieceTooLong, SyntaxKind, read_events};

#[derive(Default)]
struct Heard(Vec<(u8, SyntaxKind, String)>);

impl Events for Heard {
    fn start(&mut self, kind: SyntaxKind) {
        self.0.push((0, kind, String::new()));
    }

    fn finish(&mut self) {
        self.0.push((1, SyntaxKind::Document, String::new()));
    }

    fn token(&mut self, kind: SyntaxKind, text: &str) {
        self.0.push((2, kind, text.to_owned()));
    }
}

/// `text` given in the pieces that `sizes` (repeated) cut it into, at character boundaries.
fn in_pieces(text: &str, sizes: &[usize], limits: &Limits) -> (Heard, Vec<xmlcraft_syntax::Diagnostic>) {
    let mut reader = PieceReader::new(limits, usize::MAX);
    let mut heard = Heard::default();
    let mut at = 0;
    let mut sizes = sizes.iter().copied().cycle();
    while at < text.len() {
        let mut end = at.saturating_add(sizes.next().unwrap_or(1).max(1)).min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        reader.push(&text[at..end], &mut heard).expect("nothing is too long");
        at = end;
    }
    let diagnostics = reader.finish(&mut heard);
    (heard, diagnostics)
}

fn same(text: &str, sizes: &[usize], limits: &Limits) {
    let mut whole = Heard::default();
    let diagnostics = read_events(text, limits, &mut whole);
    let (heard, found) = in_pieces(text, sizes, limits);
    assert_eq!(found, diagnostics, "{text:?} in {sizes:?}");
    assert_eq!(heard.0, whole.0, "{text:?} in {sizes:?}");
}

const DOCUMENTS: &[&str] = &[
    "",
    "<a/>",
    "<?xml version=\"1.0\"?>\n<!DOCTYPE r [\n<!ENTITY e 'x'>\n<!ELEMENT r ANY>\n]>\n<r>&e;\n</r>\n",
    "\u{FEFF}<?xml version=\"1.0\"?><r/>",
    "<r xmlns:p=\"u\"><p:a x=\"1\" p:y='2'>text > here\r\n</p:a><!-- a\n> b --><![CDATA[ ]]> ]]><?pi >\n?></r>",
    // Broken: unclosed and stray tags, bare ampersands, an undeclared prefix, junk between the roots, a second declaration.
    "<r>\n<a>\n<p:b x='1' x='2'>\n</r></q>& <\n",
    "text only\nand more\n",
    "<r></r>\n<s>\n</s>junk\n junk <?xml version='1.0'?>",
    "<a><b></a></b>",
    "<!-- open\n<r/>",
    "<r a=\"v\n>\n<s/></r>",
];

#[test]
fn every_document_is_read_the_same_in_every_size_of_piece() {
    for text in DOCUMENTS {
        for size in [1, 2, 3, 5, 7, 16, 64, 1 << 20] {
            same(text, &[size], &Limits::default());
        }
    }
}

#[test]
fn what_is_carried_over_holds_the_limits() {
    let deep = format!("{}{}\n", "<a>\n".repeat(20), "</a>".repeat(20));
    let limits = Limits { max_depth: 5, ..Limits::default() };
    for size in [1, 4, 9, 1000] {
        same(&deep, &[size], &limits);
    }
    let many = "<r>\n&a;\n&b;\n&c;\n&d;\n</r>";
    let limits = Limits { max_diagnostics: 2, ..Limits::default() };
    for size in [1, 4, 1000] {
        same(many, &[size], &limits);
    }
}

#[test]
fn a_construct_longer_than_what_is_kept_is_refused() {
    let mut reader = PieceReader::new(&Limits::default(), 64);
    let mut heard = Heard::default();
    reader.push("<r>\n<!-- ", &mut heard).expect("short");
    assert_eq!(reader.open_elements(), 1);
    let refused = (0..20).map(|_| reader.push("a long comment ", &mut heard)).find_map(Result::err);
    assert_eq!(refused, Some(PieceTooLong { max: 64 }));
    // Text with line ends never piles up, however long it is.
    let mut reader = PieceReader::new(&Limits::default(), 64);
    reader.push("<r>", &mut heard).expect("short");
    for _ in 0..1000 {
        reader.push("a line of text\n", &mut heard).expect("cut at the line end");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1500))]
    #[test]
    fn and_on_any_pieces_of_markup(
        pieces in prop::collection::vec(prop::sample::select(vec![
            "<a", "<b", "</a>", "</b>", ">", "/>", " id=\"1\"", " x", "=", "\"", "'", "\n", "\r\n", "  ", "text", "&amp;", "&", "<", "a>",
            "<!--", "-->", "<![CDATA[", "]]>", "<?p ", "?>", "<?xml version=\"1.0\"?>", "<!DOCTYPE r [", "<!ENTITY e 'x'>", "]>", "é",
            "xmlns:p=\"u\"", "p:c", "-", "[", "]", "\u{FEFF}",
        ]), 0..50),
        sizes in prop::collection::vec(1usize..24, 1..6),
    ) {
        same(&pieces.concat(), &sizes, &Limits::default());
    }
}
