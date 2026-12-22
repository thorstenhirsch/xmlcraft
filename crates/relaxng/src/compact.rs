//! The compact syntax.

use crate::ast::{Loc, Pat};
use crate::load::Reading;

pub(crate) fn read(reading: &mut Reading<'_>, doc: u32, _text: &str, _location: &str, _inherited_ns: &str) -> Option<Pat> {
    reading.error(Loc::new(doc, 0..0), "the compact syntax is not supported yet");
    None
}
