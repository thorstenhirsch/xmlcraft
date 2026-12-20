//! XmlCraft patch: the marks a stylesheet compiled with
//! [`crate::parse_with_markers`] carries, for XmlCraft's XSLT debugger and
//! profiler.
//!
//! Each instruction of a sequence constructor (and each literal result
//! element, `xsl:variable`, `xsl:when` and `xsl:otherwise`) is compiled
//! between two marks: an *enter* mark before its code and an *exit* mark
//! after it, while its value is the newest local on the stack. A mark is one
//! instruction pushing the empty sequence into a local that is never read, so
//! it changes no result, error or serialization; its source span is empty and
//! encodes the mark and the offset of the element's name in the stylesheet
//! text the engine was given (see [`encode`]). Real spans are offsets into a
//! text, far below half the address space, so a mark cannot be taken for one.
//! [`crate::parse`] compiles without marks, as before.

use std::ops::Range;

/// Which side of an instruction a mark is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// Before the instruction's code.
    Enter,
    /// After it (its value is the newest local on the stack).
    Exit,
}

/// Marks are above this.
const HALF: usize = usize::MAX / 2;

/// The span start (and end) of a mark at `offset` (the element's name in the
/// stylesheet text); none for an offset too large to encode.
pub fn encode(mark: Mark, offset: usize) -> Option<usize> {
    let side = match mark {
        Mark::Enter => 0,
        Mark::Exit => 1,
    };
    let code = offset.checked_mul(2)?.checked_add(side)?;
    if code >= HALF {
        return None;
    }
    Some(usize::MAX - code)
}

/// The mark a span is, with the offset of the element's name; none for a
/// span that is not a mark.
pub fn decode(span: Range<usize>) -> Option<(Mark, usize)> {
    if span.start != span.end || span.start <= HALF {
        return None;
    }
    let code = usize::MAX - span.start;
    let mark = if code % 2 == 0 { Mark::Enter } else { Mark::Exit };
    Some((mark, code / 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_decodes_to_itself_and_a_real_span_is_not_a_mark() {
        for offset in [1, 2, 1000, HALF / 2 - 1] {
            for mark in [Mark::Enter, Mark::Exit] {
                let code = encode(mark, offset).expect("encodable");
                assert_eq!(decode(code..code), Some((mark, offset)));
            }
        }
        assert_eq!(encode(Mark::Enter, HALF), None);
        assert_eq!(encode(Mark::Exit, usize::MAX), None);
        assert_eq!(decode(0..0), None);
        assert_eq!(decode(5..9), None);
        assert_eq!(decode(HALF..HALF), None);
    }
}
