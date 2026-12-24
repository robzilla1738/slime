//! LSP 3.17 JSON-RPC language server for Slime backed directly by [`slime_db::SlimeDb`].
//!
//! Zero external dependencies; includes a strict RFC 8259 JSON codec, bounded
//! `Content-Length` message framing, full LSP request/notification dispatch,
//! and UTF-16 position conversion.

pub mod json;
pub mod server;
pub mod transport;

pub use json::{JsonError, JsonValue};
pub use server::LspServer;
pub use transport::{read_message, write_message, TransportError};

mod costs;
