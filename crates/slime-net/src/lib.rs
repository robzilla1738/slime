//! Zero-dependency HTTP/1.1, RFC 9113 HTTP/2 + RFC 7541 HPACK, RFC 6455 WebSocket,
//! and interface-hash-checked capability RPC engine (`Http.serve` / `Cap.Remote`).

#![forbid(unsafe_code)]

pub mod crypto;
pub mod hpack;
mod hpack_tables;
pub mod http1;
pub mod http2;
pub mod rpc;
pub mod ws;

pub use crypto::{base64_encode, sha1, sha256, sha256_hex};
pub use hpack::{HpackDecoder, HpackEncoder, HpackError};
pub use http1::{
    decode_chunked, encode_chunked, Http1Config, Http1ConnPool, Http1Error, Http1Request,
    Http1Response, Reply, ReplyStatus,
};
pub use http2::{
    H2Connection, H2Error, H2ErrorCode, H2Event, H2Frame, H2FrameHeader, H2FrameType, H2Stream,
    H2StreamState, CLIENT_PREFACE, DEFAULT_INITIAL_WINDOW, DEFAULT_MAX_FRAME_SIZE,
};
pub use rpc::{
    IfaceDigest, RpcClient, RpcEnvelope, RpcError, RpcResponse, RpcServer, RpcTransport,
    RPC_MAGIC,
};
pub use ws::{
    ws_accept_key, WsCloseCode, WsConfig, WsError, WsFrame, WsMessage, WsOpcode, WsReassembler,
};
