//! XmlCraft patch: where `fn:unparsed-text`, `fn:unparsed-text-lines`, `fn:unparsed-text-available` and `fn:json-doc` read
//! from. The engine reads nothing itself: the embedder gives a [`TextResources`] (XmlCraft reads through the same resolver, root
//! confinement and budget as module imports) or none, and then every such read is FOUT1170.

use std::fmt;
use std::rc::Rc;

/// Reads the resources a query names.
pub trait TextResources {
    /// The bytes of the resource `href` names, as the query wrote it (the embedder resolves it against the query's location), or
    /// why it cannot be read.
    fn read(&self, href: &str) -> Result<Vec<u8>, String>;
}

/// A shared [`TextResources`].
#[derive(Clone)]
pub struct TextResourcesRef(pub Rc<dyn TextResources>);

impl fmt::Debug for TextResourcesRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TextResourcesRef(..)")
    }
}
