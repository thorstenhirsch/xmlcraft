//! # xmlcraft-ai
//!
//! XmlCraft's client for AI providers. It decides which provider answers ([`config`]), builds what is sent to it ([`request`]), reads
//! the answer as it arrives ([`stream`]) and says in one line what went wrong ([`error`]).
//!
//! It opens no connection: [`Transport`] does, and the native one is in `xmlcraft-platform`. So everything here runs on every target
//! and is tested without a network.
//!
//! What this crate never does: take a provider, an address or a key from a document. They come from the person's preferences, the
//! operating system's keychain or the environment ([`config::resolve`]).
//!
//! - **Layer:** L0.

#![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing))]

mod client;
pub mod config;
pub mod error;
pub mod extract;
pub mod prompt;
pub mod provider;
pub mod request;
pub mod stream;

pub use client::{Head, Transport, complete, list_models};
pub use config::{Choice, Config, Secret};
pub use error::AiError;
pub use prompt::{Part, Prompt, Role, Turn};
pub use provider::{Provider, Wire};
pub use request::HttpRequest;
pub use stream::{MAX_REPLY_BYTES, Progress, Reply, Stop};
