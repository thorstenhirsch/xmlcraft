#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! xmlcraft-platform: what only a native build can do.
//!
//! - **Layer:** L7. The native code is behind `cfg(not(target_arch = "wasm32"))`; on the web the same functions exist so that the crate
//!   compiles for it: those that return `io::Result` fail with `ErrorKind::Unsupported`, and `changed_on_disk` reports
//!   `DiskChange::Missing`. Callers say "not available" instead of failing to build.
//! - [`file_uri`]: the path a `file:` URI names.
//! - [`schema_files`]: the files the resolver reads (the external parts of DTDs and the documents of schemas).
//! - [`network`]: what the resolvers download with ([`network::Network`]: the client, the cache and the clock). [`http`] (the client, `ureq` over rustls) and [`disk_cache`] (the downloaded copies, kept between runs) are native only;
//!   on the web `Network::standard()` is a network that downloads nothing.
//! - [`client`]: sending a request a person asked for (any method, headers and body) and reading the whole answer: what the SOAP client
//!   and the request builders use (on the web `send` says it is not available).
//! - [`ai`]: the connection to AI providers that `xmlcraft-ai` asks through, and the keys a person saved, in the system keychain.
//! - [`files`]: reading a file with a size limit, writing it atomically (a crash or a full disk leaves the old file whole), and noticing
//!   that something else changed or removed it.
//! - [`folder_compare`]: two folders compared, file by file, as the Compare tool compares documents.
//! - [`search`] and [`replace`]: Find and Replace in Files (the folder walked by [`walk`]); a file open in the editor is searched as it is
//!   there, and its replacements come back as edits for its buffer instead of being written.
//! - [`project`]: a folder worked with as a whole: its files listed one folder at a time, every file the engine checks validated, and
//!   the declarations of its schemas found by name.
//! - [`project_ops`]: files and folders of a project made, renamed, moved and deleted (into the Trash where there is one), inside the
//!   folder and never over what is there.
//! - `large_file` (native only): a file too large to be opened, read in pieces for a streaming check.
//! - `instance` (native only): one window takes the files that later launches are given.

pub mod ai;
pub mod client;
#[cfg(not(target_arch = "wasm32"))]
pub mod disk_cache;
pub mod file_uri;
pub mod files;
pub mod folder_compare;
#[cfg(not(target_arch = "wasm32"))]
pub mod http;
#[cfg(not(target_arch = "wasm32"))]
pub mod instance;
#[cfg(not(target_arch = "wasm32"))]
pub mod large_file;
pub mod network;
pub mod project;
pub mod project_ops;
pub mod proxy;
pub mod recovery;
pub mod replace;
pub mod schema_files;
pub mod search;
pub mod walk;
