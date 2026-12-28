//! Zero-dependency HTTP/1.1, RFC 9113 HTTP/2 + RFC 7541 HPACK, RFC 6455 WebSocket,
//! and interface-hash-checked capability RPC engine (`Http.serve` / `Cap.Remote`).

#![forbid(unsafe_code)]

pub mod crypto;
pub mod hpack;
mod hpack_tables;
pub mod http1;
pub mod http2;
pub mod rpc;
pub mod tls;
pub mod ws;

pub use crypto::{base64_encode, sha1, sha256, sha256_hex};
pub use hpack::{HpackDecoder, HpackEncoder, HpackError};
pub use http1::{
    decode_chunked, encode_chunked, Http1Config, Http1ConnPool, Http1ConnReader, Http1Error,
    Http1Request, Http1Response, OwnedHttp1Request, Reply, ReplyStatus,
};
pub use http2::{
    H2Connection, H2Error, H2ErrorCode, H2Event, H2Frame, H2FrameHeader, H2FrameType, H2Stream,
    H2StreamState, CLIENT_PREFACE, DEFAULT_INITIAL_WINDOW, DEFAULT_MAX_FRAME_SIZE,
};
pub use rpc::{
    IfaceDigest, RpcClient, RpcEnvelope, RpcError, RpcResponse, RpcServer, RpcTransport,
    RPC_MAGIC,
};
pub use tls::{
    decode_https_records, decode_https_request, decode_https_response, decode_tls_record,
    encode_https_request, encode_https_response, encode_tls_record, negotiate_alpn,
    verify_hostname, AlpnState, TlsConfig, TlsContentType, TlsError, TlsRecord, TlsRotationEpoch,
    TlsSession, TlsTrustConfig, TlsVerifyError, TLS_LEGACY_VERSION_1_0, TLS_LEGACY_VERSION_1_2,
    TLS_MAX_RECORD_LEN, TLS_RECORD_HEADER_LEN, TLS_REC_ALERT, TLS_REC_APPDATA, TLS_REC_HANDSHAKE,
    TLS_VERSION_1_2, TLS_VERSION_1_3,
};
pub use ws::{
    ws_accept_key, ws_build_client_handshake, ws_build_server_handshake_response,
    ws_parse_server_handshake, ws_verify_client_handshake_response, WsCloseCode, WsConfig,
    WsError, WsFlowControl, WsFrame, WsMessage, WsOpcode, WsReassembler, WsSession, WsSessionState,
};
