//! Indenting HTML so that a browser shows the same page.
//!
//! Only white space is written, and only where it cannot be seen:
//! - a line is broken beside a block (a `div`, a list item, a table cell …), inside one only when it holds blocks itself;
//! - elsewhere white space that already breaks a line is indented anew, and other white space is left as it is, as is the absence of
//!   white space;
//! - nothing inside `pre`, `textarea`, `script`, `style`, `title`, `noscript`, `svg`, `math`, or an element whose `style` sets
//!   `white-space` is touched.
//!
//! Text is never re-wrapped. A page that shows a list item as `inline-block` by its style sheet gets a space between such items: the
//! formatter knows the elements, not the style sheets.
//!
//! Markup whose tree is in doubt (an element not closed, an end tag with nothing to end) is refused, as broken XML is.

use std::ops::Range;

use xmlcraft_html::{Code, Document, Element, parse};
use xmlcraft_text::Edit;

use crate::{FormatError, FormatOptions, line_break, push_if_different};

/// The elements a browser lays out as blocks (or table parts, or list items): white space beside one shows nothing.
const BLOCK: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "legend",
    "li",
    "listing",
    "main",
    "menu",
    "nav",
    "ol",
    "optgroup",
    "option",
    "p",
    "plaintext",
    "pre",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
    "xmp",
];

/// What shows nothing where the head of a page has it (between words of a text a line break beside one could show).
const IN_HEAD: &[&str] = &["base", "link", "meta", "noscript", "script", "style", "template", "title"];

/// The elements whose white space counts, or whose content is not HTML.
const AS_WRITTEN: &[&str] = &["listing", "math", "noscript", "plaintext", "pre", "script", "style", "svg", "textarea", "title", "xmp"];

/// What a problem of the reader makes of the tree: in doubt, or merely odd.
fn leaves_the_tree_in_doubt(code: Code) -> bool {
    matches!(
        code,
        Code::HtmlUnclosedElement
            | Code::HtmlUnclosedBefore
            | Code::HtmlStrayEndTag
            | Code::HtmlVoidEndTag
            | Code::HtmlUnfinishedTag
            | Code::HtmlUnterminatedComment
            | Code::HtmlTooDeep
    )
}

#[derive(Clone, Copy)]
enum Token {
    Start(usize),
    End(usize),
    Comment,
    Doctype,
}

struct Page<'a> {
    elements: &'a [Element],
    /// Whether each element holds a block.
    holds_block: Vec<bool>,
}

impl Page<'_> {
    fn is_block(&self, index: usize) -> bool {
        let Some(element) = self.elements.get(index) else { return false };
        let name = element.name.as_str();
        BLOCK.contains(&name)
            || (IN_HEAD.contains(&name)
                && element.parent.and_then(|p| self.elements.get(p)).is_none_or(|p| matches!(p.name.as_str(), "head" | "html")))
    }

    fn holds_block(&self, index: usize) -> bool {
        self.holds_block.get(index).copied().unwrap_or(false)
    }

    fn depth(&self, index: usize) -> usize {
        self.elements.get(index).map_or(0, |e| e.depth)
    }

    /// Whether a line may be broken after `token`, whatever follows.
    fn breaks_after(&self, token: Token) -> bool {
        match token {
            Token::Doctype => true,
            Token::Comment => false,
            Token::Start(e) => {
                let empty = self.elements.get(e).is_some_and(|x| xmlcraft_html::data::is_void(&x.name));
                self.is_block(e) && (empty || self.holds_block(e))
            }
            Token::End(e) => self.is_block(e),
        }
    }

    /// Whether a line may be broken before `token`, whatever precedes.
    fn breaks_before(&self, token: Token) -> bool {
        match token {
            Token::Doctype | Token::Comment => false,
            Token::Start(e) => self.is_block(e),
            Token::End(e) => self.is_block(e) && self.holds_block(e),
        }
    }

    fn keeps_white_space(&self, index: usize) -> bool {
        self.elements.get(index).is_some_and(|e| {
            e.foreign
                || AS_WRITTEN.contains(&e.name.as_str())
                || e.attribute("style").and_then(|a| a.value.as_deref()).is_some_and(|v| v.to_ascii_lowercase().contains("white-space"))
        })
    }
}

/// The white space characters of HTML.
fn is_html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{C}')
}

fn tokens(document: &Document) -> Vec<(Range<usize>, Token)> {
    let mut tokens: Vec<(Range<usize>, Token)> = Vec::new();
    for (index, element) in document.elements.iter().enumerate() {
        tokens.push((element.start_tag.clone(), Token::Start(index)));
        if let Some(end) = &element.end_tag {
            tokens.push((end.clone(), Token::End(index)));
        }
    }
    tokens.extend(document.comments.iter().map(|c| (c.clone(), Token::Comment)));
    tokens.extend(document.doctype.iter().map(|d| (d.clone(), Token::Doctype)));
    tokens.sort_by_key(|(range, _)| range.start);
    tokens
}

/// [`pretty_print`] with the line ending the document has most of (see [`crate::pretty_print_settled`]).
pub fn pretty_print_settled(text: &str, options: &FormatOptions) -> Result<Vec<Edit>, FormatError> {
    crate::settle(text, options, pretty_print)
}

/// The edits that indent the HTML `text`. The line ending written is `options.eol`.
pub fn pretty_print(text: &str, options: &FormatOptions) -> Result<Vec<Edit>, FormatError> {
    let document = parse(text);
    if let Some(problem) = document.diagnostics.iter().find(|d| leaves_the_tree_in_doubt(d.code)) {
        return Err(FormatError::NotWellFormed { message: problem.message(), offset: problem.span.start });
    }
    if document.truncated {
        return Err(FormatError::Refused { message: "the page is too large or nested too deeply to format".to_owned() });
    }
    let mut holds_block = vec![false; document.elements.len()];
    let mut page = Page { elements: &document.elements, holds_block: Vec::new() };
    for (index, element) in document.elements.iter().enumerate() {
        if page.is_block(index)
            && let Some(held) = element.parent.and_then(|p| holds_block.get_mut(p))
        {
            *held = true;
        }
    }
    page.holds_block = holds_block;

    let tokens = tokens(&document);
    let mut edits = Vec::new();
    // The elements open where the reading is, and how many of them keep their white space.
    let mut open: Vec<usize> = Vec::new();
    let mut kept = 0usize;
    let close = |open: &mut Vec<usize>, kept: &mut usize| {
        if let Some(e) = open.pop()
            && page.keeps_white_space(e)
        {
            *kept = kept.saturating_sub(1);
        }
    };
    let mut previous: Option<(usize, Token)> = None;
    for (range, token) in &tokens {
        if let Some((from, before)) = previous
            && kept == 0
            && let Some(gap) = text.get(from..range.start)
        {
            let content = open.last().map_or(0, |e| page.depth(*e).saturating_add(1));
            let here = match *token {
                Token::Start(e) | Token::End(e) => page.depth(e),
                Token::Comment | Token::Doctype => content,
            };
            let (after, ahead) = (page.breaks_after(before), page.breaks_before(*token));
            let core = gap.trim_matches(is_html_space);
            let has_break = |s: &str| s.contains(['\n', '\r']);
            if core.is_empty() {
                if after || ahead || has_break(gap) {
                    let whole = from..range.start;
                    let desired = line_break(text, &whole, options, here, true);
                    push_if_different(text, whole, desired, &mut edits);
                }
            } else {
                let lead = from..from.saturating_add(gap.len() - gap.trim_start_matches(is_html_space).len());
                let trail = range.start.saturating_sub(gap.len() - gap.trim_end_matches(is_html_space).len())..range.start;
                for (run, forced, depth) in [(lead, after, content), (trail, ahead, here)] {
                    if forced || text.get(run.clone()).is_some_and(has_break) {
                        let desired = line_break(text, &run, options, depth, true);
                        push_if_different(text, run, desired, &mut edits);
                    }
                }
            }
        }
        match *token {
            Token::Start(e) => {
                let parent = page.elements.get(e).and_then(|x| x.parent);
                while open.last().is_some_and(|top| Some(*top) != parent) {
                    close(&mut open, &mut kept);
                }
                if !page.elements.get(e).is_some_and(|x| xmlcraft_html::data::is_void(&x.name) || x.span == x.start_tag) {
                    open.push(e);
                    kept = kept.saturating_add(usize::from(page.keeps_white_space(e)));
                }
            }
            Token::End(e) => {
                while open.contains(&e) {
                    close(&mut open, &mut kept);
                }
            }
            Token::Comment | Token::Doctype => {}
        }
        previous = Some((range.end, *token));
    }
    Ok(edits)
}
