//! Pure-Slime `order_service` server library linking `liborder_service.a` with
//! `slime-net` (HTTP/1.1, HTTP/2, WebSocket, RPC) and `slime-store` (CRC32C WAL/CoW).

pub mod bench;
pub mod engine;
pub mod protocol;
pub mod server;
pub mod slime_ffi;

pub use engine::OrderEngine;
pub use protocol::{parse_import_body, parse_lookup_target, ImportRequest, LookupTarget, Problem};
pub use server::{iface_digest, OrderServer, ServiceConfig, ORDER_SERVICE_IFACE_JSON};
