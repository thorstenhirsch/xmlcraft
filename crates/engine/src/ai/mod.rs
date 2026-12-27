//! What the engine asks a model, and what it makes of the answer. No module here talks to anybody: the caller sends the prompt
//! (`xmlcraft-ai` through a transport), and what comes back is checked before a person is offered it.

pub mod excerpt;
pub mod explain;
pub mod fix;
pub mod grammar;
pub mod opinion;
pub mod query;
pub mod read_invoice;
pub mod shape;
pub mod transform;
pub mod values;
