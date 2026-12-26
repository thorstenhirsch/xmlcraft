//! A DTD written as an XML Schema, and an XML Schema written as a DTD.
//!
//! The two languages do not say the same things, so what the other one cannot express is listed in the notes, and written at the top of
//! the result: a translation accepts every document the original accepted wherever that can be done, and says where it accepts more.

mod from_dtd;
mod from_xsd;

pub use from_dtd::dtd_to_xsd;
pub use from_xsd::xsd_to_dtd;

/// The most notes one translation keeps.
const MAX_NOTES: usize = 40;

/// A grammar written in the other language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Translated {
    pub text: String,
    /// What the other language cannot say, or could not be said.
    pub notes: Vec<String>,
}

/// The notes of a translation: each said once, and not without end.
#[derive(Default)]
struct Notes(Vec<String>);

impl Notes {
    fn add(&mut self, note: String) {
        if self.0.len() < MAX_NOTES && !self.0.contains(&note) {
            self.0.push(note);
        }
    }
}

/// The text of a comment that says `note`: `--` cannot be written in one.
fn comment(note: &str) -> String {
    let mut text = note.replace("--", "- -").replace("--", "- -");
    if text.ends_with('-') {
        text.push(' ');
    }
    format!("<!-- {text} -->\n")
}
