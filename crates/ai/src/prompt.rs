//! What a model is asked: the instructions and the turns of the conversation.

use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    /// An earlier answer of the model, sent back when it is asked to correct it.
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// A picture as PNG: a page of an invoice that has no text of its own.
    Png(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub role: Role,
    pub parts: Vec<Part>,
}

/// A question, with everything that goes to the provider. Nothing else is sent: [`Prompt::shown`] is what a person can read before
/// or after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub system: String,
    pub turns: Vec<Turn>,
}

impl Prompt {
    pub fn new(system: impl Into<String>, question: impl Into<String>) -> Self {
        Self { system: system.into(), turns: vec![Turn { role: Role::User, parts: vec![Part::Text(question.into())] }] }
    }

    /// Adds a picture to the last question.
    pub fn attach_png(&mut self, png: Vec<u8>) {
        if let Some(turn) = self.turns.last_mut().filter(|turn| turn.role == Role::User) {
            turn.parts.push(Part::Png(png));
        }
    }

    /// Adds the model's answer and what was wrong with it, to ask once more.
    pub fn ask_again(&mut self, answer: impl Into<String>, problem: impl Into<String>) {
        self.turns.push(Turn { role: Role::Assistant, parts: vec![Part::Text(answer.into())] });
        self.turns.push(Turn { role: Role::User, parts: vec![Part::Text(problem.into())] });
    }

    pub fn has_pictures(&self) -> bool {
        self.turns.iter().flat_map(|turn| &turn.parts).any(|part| matches!(part, Part::Png(_)))
    }

    /// Everything that is sent, as text a person can read. A picture is named with its size.
    pub fn shown(&self) -> String {
        let mut out = format!("[instructions]\n{}\n", self.system);
        for turn in &self.turns {
            out.push_str(match turn.role {
                Role::User => "\n[question]\n",
                Role::Assistant => "\n[earlier answer]\n",
            });
            for part in &turn.parts {
                match part {
                    Part::Text(text) => {
                        out.push_str(text);
                        out.push('\n');
                    }
                    Part::Png(png) => {
                        // Writing to a String does not fail.
                        let _ = writeln!(out, "[a picture, {} KB]", png.len().div_ceil(1024));
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_sent_is_shown() {
        let mut prompt = Prompt::new("Be exact.", "What is wrong?");
        prompt.attach_png(vec![0; 3000]);
        prompt.ask_again("Nothing.", "That does not validate.");
        assert!(prompt.has_pictures());
        assert_eq!(
            prompt.shown(),
            "[instructions]\nBe exact.\n\n[question]\nWhat is wrong?\n[a picture, 3 KB]\n\n[earlier answer]\nNothing.\n\n[question]\nThat does not validate.\n"
        );
        assert!(!Prompt::new("", "").has_pictures());
    }
}
