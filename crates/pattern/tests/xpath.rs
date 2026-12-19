//! XPath regular expressions: the examples of Functions and Operators 3.1 (§5.6), the flags, and what has no translation.

use xmlcraft_pattern::{Analyzed, ErrorKind, MatchPart, XPathRegex, XPathRegexError};

fn regex(pattern: &str, flags: &str) -> XPathRegex {
    XPathRegex::new(pattern, flags).unwrap_or_else(|e| panic!("{pattern:?} {flags:?}: {e}"))
}

fn matches(input: &str, pattern: &str, flags: &str) -> bool {
    regex(pattern, flags).is_match(input).expect("runs")
}

fn replace(input: &str, pattern: &str, replacement: &str, flags: &str) -> String {
    regex(pattern, flags).replace(input, replacement).expect("replaces")
}

fn tokenize(input: &str, pattern: &str, flags: &str) -> Vec<String> {
    regex(pattern, flags).tokenize(input).expect("tokenizes")
}

const POEM: &str = "Kaum hat dies der Hahn gesehen,\nFängt er auch schon an zu krähen:\nKikeriki! Kikikerikih!!\nTak, tak, tak! - da kommen sie.\n";

#[test]
fn the_examples_of_matches() {
    assert!(matches("abracadabra", "bra", ""));
    assert!(matches("abracadabra", "^a.*a$", ""));
    assert!(!matches("abracadabra", "^bra", ""));
    assert!(!matches(POEM, "Kaum.*krähen", ""));
    assert!(matches(POEM, "Kaum.*krähen", "s"));
    assert!(matches(POEM, "^Kaum.*gesehen,$", "m"));
    assert!(!matches(POEM, "^Kaum.*gesehen,$", ""));
    assert!(matches(POEM, "kiki", "i"));
}

#[test]
fn the_examples_of_replace() {
    assert_eq!(replace("abracadabra", "bra", "*", ""), "a*cada*");
    assert_eq!(replace("abracadabra", "a.*a", "*", ""), "*");
    assert_eq!(replace("abracadabra", "a.*?a", "*", ""), "*c*bra");
    assert_eq!(replace("abracadabra", "a", "", ""), "brcdbr");
    assert_eq!(replace("abracadabra", "a(.)", "a$1$1", ""), "abbraccaddabbra");
    assert_eq!(replace("AAAA", "A+", "b", ""), "b");
    assert_eq!(replace("AAAA", "A+?", "b", ""), "bbbb");
    assert_eq!(replace("darted", "^(.*?)d(.*)$", "$1c$2", ""), "carted");
    assert_eq!(replace("a.b.c", ".", "$", "q"), "a$b$c");
    assert_eq!(regex(".?", "").replace("abc", "x"), Err(XPathRegexError::MatchesEmpty));
    assert_eq!(regex("a", "").replace("abc", "$x"), Err(XPathRegexError::Replacement(0)));
}

#[test]
fn the_examples_of_tokenize() {
    assert_eq!(tokenize("The cat sat on the mat", "\\s+", ""), ["The", "cat", "sat", "on", "the", "mat"]);
    assert_eq!(tokenize("1, 15, 24, 50", ",\\s*", ""), ["1", "15", "24", "50"]);
    assert_eq!(tokenize("1,15,,24,50,", ",", ""), ["1", "15", "", "24", "50", ""]);
    assert_eq!(tokenize("Some unparsed <br> HTML <BR> text", "\\s*<br>\\s*", "i"), ["Some unparsed", "HTML", "text"]);
    assert!(tokenize("", "\\s+", "").is_empty());
    assert_eq!(regex("a*", "").tokenize("abc"), Err(XPathRegexError::MatchesEmpty));
}

#[test]
fn analyze_string_nests_the_groups() {
    let text = |s: &str| MatchPart::Text(s.to_owned());
    let group = |number, parts| MatchPart::Group { number, parts };
    assert_eq!(
        regex("((a)(b))|c", "").analyze("xabc").expect("analyzes"),
        [
            Analyzed::NonMatch("x".into()),
            Analyzed::Match(vec![group(1, vec![group(2, vec![text("a")]), group(3, vec![text("b")])])]),
            Analyzed::Match(vec![text("c")]),
        ]
    );
    // A group that matched in an earlier round of a repetition is beside the group around it, where its text is.
    assert_eq!(regex("((a)|b)+", "").analyze("ab").expect("analyzes"), [Analyzed::Match(vec![group(2, vec![text("a")]), group(1, vec![text("b")])])]);
    // An empty group is there, empty.
    assert_eq!(regex("(a?)b", "").analyze("b").expect("analyzes"), [Analyzed::Match(vec![group(1, vec![]), text("b")])]);
}

#[test]
fn a_line_start_is_not_after_a_newline_that_ends_the_string() {
    // F&O 3.1 §5.6.1.1: with `m`, `^` is the start of the string and the place after a newline other than one that is the last
    // character; `$` is the place before a newline and the end of the string.
    assert!(!matches("ab\ncd\n", "^$", "m"));
    assert!(matches("ab\n\ncd\n", "^$", "m"));
    assert!(matches("ab\ncd\n", "^cd$", "m"));
    assert!(!matches("ab\n", "\\n^", "m"));
    assert!(matches("ab\n", "b\\n$", "m"));
    assert!(matches("ab\n", "b$", "m"));
    assert_eq!(replace("ab\ncd\n", "^\\w", "#", "m"), "#b\n#d\n");
    assert_eq!(replace("ab\ncd\n", "\\w$", "#", "m"), "a#\nc#\n");
    assert_eq!(replace("ab\ncd\n", "d\\s*$", "#", "m"), "ab\nc#");
    assert_eq!(tokenize("ab\ncd\n", "\\n^", "m"), ["ab", "cd\n"]);
    assert_eq!(
        regex("(d)(\\n)$", "m").analyze("cd\n").expect("analyzes"),
        [
            Analyzed::NonMatch("c".into()),
            Analyzed::Match(vec![
                MatchPart::Group { number: 1, parts: vec![MatchPart::Text("d".into())] },
                MatchPart::Group { number: 2, parts: vec![MatchPart::Text("\n".into())] },
            ]),
        ]
    );
    // Without `m`, `$` is the end of the string only.
    assert!(!matches("ab\n", "b$", ""));
}

#[test]
fn case_variants_are_those_of_the_specification() {
    // F&O 3.1 §5.6.1.1: c2 is a case variant of c1 when their lower cases or their upper cases are equal.
    assert!(matches("\u{212A}", "[A-Z]", "i"), "KELVIN SIGN, whose lower case is k");
    assert!(matches("\u{212A}", "k", "i"));
    assert!(matches("\u{3C2}", "\u{3C3}", "i"), "final sigma and sigma share the upper case");
    assert!(matches("\u{131}", "i", "i"), "dotless i and i share the upper case");
    assert!(matches("\u{17F}", "S", "i"), "long s and S");
    assert!(!matches("\u{130}", "i", "i"), "the lower case of I with a dot is two characters");
    assert!(matches("x", "[A-Z-[OI]]", "i"));
    assert!(!matches("i", "[A-Z-[OI]]", "i"));
    assert!(!matches("q", "[^Q]", "i"));
    assert!(!matches("m", "\\p{Lu}", "i"), "a category is not widened");
    assert!(matches("ABC", "abc", "iq"));
}

#[test]
fn flags_and_their_errors() {
    assert_eq!(XPathRegex::new("a", "p").map(|_| ()), Err(XPathRegexError::Flags('p')));
    // x takes the white space out before the pattern is read, also after a backslash: `a\ b` is `a\b`, which is no escape.
    assert_eq!(XPathRegex::new("a\\ b", "x").map(|_| ()).map_err(|e| e.code()), Err("FORX0002"));
    assert!(matches("ab", "a b", "x"));
    assert!(matches("a b", "a[ ]b", "x"), "but not inside a class");
    assert!(matches("a.b(", "a.b(", "q"));
    assert!(!matches("axb", "a.b", "q"));
    assert!(matches("a\nb", "a.b", "s"));
    assert!(!matches("a\nb", "a.b", ""));
    assert!(!matches("a\rb", "a.b", ""));
}

#[test]
fn back_references_have_no_translation_and_invalid_patterns_say_where() {
    let e = XPathRegex::new("(a)\\1", "").expect_err("a back-reference");
    assert!(matches!(e, XPathRegexError::Pattern(ref p) if p.kind == ErrorKind::BackReference), "{e:?}");
    for bad in ["(", "[a", "a**", "\\p{Foo}", "(?=a)", "\\0", "a{2,1}", "\\b"] {
        let e = XPathRegex::new(bad, "").expect_err(bad);
        assert_eq!(e.code(), "FORX0002", "{bad}");
    }
    // A pattern too large for the automaton is refused when it is compiled, not built.
    let e = XPathRegex::new("(\\w{1000}){1000}", "").expect_err("too large");
    assert!(matches!(e, XPathRegexError::Pattern(ref p) if p.kind == ErrorKind::TooComplex), "{e:?}");
}

#[test]
fn the_work_of_a_search_is_bounded() {
    // `\w{500}` compiles to a large automaton; on a long enough input the product of the two is over the bound and the search is
    // refused before it starts, not run for minutes.
    let big = regex("\\w{500}x", "");
    let long = "a".repeat(64 * 1024 * 1024);
    assert_eq!(big.is_match(&long), Err(XPathRegexError::TooMuchWork));
    assert_eq!(big.is_match("abc"), Ok(false));
}

#[test]
fn blocks_of_unicode_and_categories_of_one_character() {
    // XPath names the blocks of the Unicode database (QT3 re00256, fn-replace-58), besides those of XML Schema.
    assert!(matches("\u{1F600}", "^\\p{IsEmoticons}$", ""));
    assert!(matches("\u{F0000}", "\\p{IsSupplementaryPrivateUseArea-A}", ""));
    assert!(matches("\u{20D0}", "\\p{IsCombiningDiacriticalMarksforSymbols}", ""));
    assert!(matches("a", "\\p{IsBasicLatin}", ""));
    assert!(XPathRegex::new("\\p{IsNoSuchBlock}", "").is_err());
    // `Zl` and `Zp` have one character each (QT3 re00163, re00164); they were read as no category.
    assert!(matches("\u{2028}", "^\\p{Zl}$", ""));
    assert!(matches("\u{2029}", "^\\P{Zl}$", ""));
    assert!(matches("\u{2029}", "^\\p{Zp}$", ""));
    assert!(xmlcraft_pattern::Pattern::new("\\p{Zl}").is_ok_and(|p| p.is_match("\u{2028}")), "the pattern facet too");
}
