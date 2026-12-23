//! A [`Loader`] that asks the resolver: the documents a schema names are found among the documents that are open, in the user's
//! catalogs and at their locations, as the policy of the resolver says.

use xmlcraft_resolve::{Budget, Request, Resolver};
use xmlcraft_text::encoding::{decode, sniff};

use crate::load::{Loaded, Loader};

/// Loads the documents of a schema through a [`Resolver`]. One loader is one load: it has a budget of its own.
pub struct ResolvingLoader<'r> {
    resolver: &'r Resolver,
    budget: Budget,
    /// For each reference asked: what it was and where it was found, or why it was not.
    pub log: Vec<String>,
    /// The documents that were read, as (location, text): to say where in them a problem is.
    pub read: Vec<(String, String)>,
}

impl<'r> ResolvingLoader<'r> {
    pub fn new(resolver: &'r Resolver) -> Self {
        Self { resolver, budget: Budget::default(), log: Vec::new(), read: Vec::new() }
    }

    /// The document `reference` names, relative to `base`.
    pub fn fetch(&mut self, reference: &str, base: &str) -> Result<Loaded, String> {
        let request = Request::uri(reference, base);
        match self.resolver.resolve(&request, &mut self.budget) {
            Ok(found) => {
                let decoded = decode(&found.bytes, &sniff(&found.bytes));
                if decoded.lossy {
                    return Err(format!("{}: it has bytes that are not valid in its encoding", found.location));
                }
                self.log.push(format!("{reference}: found at {}", found.location));
                self.read.push((found.location.clone(), decoded.text.clone()));
                Ok(Loaded { text: decoded.text, location: found.location })
            }
            Err(failure) => {
                self.log.push(format!("{reference}: {failure}"));
                Err(failure.message)
            }
        }
    }
}

impl Loader for ResolvingLoader<'_> {
    fn load(&mut self, href: &str, base: &str) -> Result<Loaded, String> {
        self.fetch(href, base)
    }

    fn identity(&self, location: &str) -> String {
        self.resolver.identity(location)
    }
}
