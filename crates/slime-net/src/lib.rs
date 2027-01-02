//! HTTP/1.1, RFC 9113 HTTP/2 + RFC 7541 HPACK, RFC 6455 WebSocket,
//! and interface-hash-checked capability RPC engine (`Http.serve` / `Cap.Remote`).

#![forbid(unsafe_code)]
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

#[cfg(all(feature = "secure-h3", not(target_arch = "wasm32")))]
pub mod secure_h3;
#[cfg(feature = "std")]
pub mod admission;
pub mod crypto;
#[cfg(feature = "std")]
pub mod hpack;
#[cfg(feature = "std")]
mod hpack_tables;
pub mod http1;
#[cfg(feature = "std")]
pub mod http2;
#[cfg(feature = "std")]
pub mod http3;
#[cfg(feature = "std")]
pub mod qpack;
#[cfg(feature = "std")]
pub mod quic;
#[cfg(feature = "std")]
pub mod rpc;
#[cfg(feature = "std")]
pub mod tls;
#[cfg(feature = "std")]
pub mod unified;
pub mod ws;

#[cfg(feature = "std")]
pub use admission::{
    AdmissionBudget, AdmissionSnapshot, ConnectionLease, TransportKind, WorkerLease,
};
pub use crypto::{base64_encode, sha1, sha256, sha256_hex};
#[cfg(feature = "std")]
pub use hpack::{HpackDecoder, HpackEncoder, HpackError};
pub use http1::{
    decode_chunked, encode_chunked, Http1Config, Http1ConnPool, Http1ConnReader, Http1Error,
    Http1Request, Http1Response, OwnedHttp1Request, Reply, ReplyStatus,
};
#[cfg(feature = "std")]
pub use http2::{
    H2Connection, H2Error, H2ErrorCode, H2Event, H2Frame, H2FrameHeader, H2FrameType, H2Stream,
    H2StreamState, CLIENT_PREFACE, DEFAULT_INITIAL_WINDOW, DEFAULT_MAX_FRAME_SIZE,
};
#[cfg(feature = "std")]
pub use http3::{H3Connection, H3Error, H3ErrorCode, H3Event, H3Frame, H3Settings};
#[cfg(feature = "std")]
pub use qpack::{
    encode_insert_count_increment, encode_section_ack, encode_stream_cancel, DecoderInstruction,
    EncodedFieldSection, QpackDecoder, QpackEncoder, QpackError,
};
#[cfg(feature = "std")]
pub use quic::{
    decode_packet, decode_packet_number, decode_varint, derive_initial_secrets, encode_packet,
    encode_packet_number_len, encode_varint, hkdf_expand_label, hkdf_extract, hmac_sha256,
    varint_len, AckRange, InitialKeys, InitialSecrets, QuicConfig, QuicConnection, QuicError,
    QuicEvent, QuicFrame, QuicHeader,
};
#[cfg(feature = "std")]
pub use unified::{
    decode_http1_request, decode_http1_response, encode_http1_request, h2_encode_frame,
    h2_feed_bytes, h3_decode_request, h3_encode_request, negotiate_protocol, quic_decode_varint,
    quic_encode_varint, ws_decode_frame, ws_encode_frame, ProtocolVersion, UnifiedError,
};
#[cfg(feature = "std")]
pub use rpc::{
    IfaceDigest, RpcClient, RpcEnvelope, RpcError, RpcResponse, RpcServer, RpcTransport,
    RPC_MAGIC,
};
#[cfg(feature = "std")]
pub use tls::{
    decode_https_records, decode_https_request, decode_https_response, decode_tls_record,
    encode_https_request, encode_https_response, encode_tls_record, negotiate_alpn,
    verify_hostname, AlpnState, TlsConfig, TlsContentType, TlsError, TlsRecord, TlsRotationEpoch,
    TlsSession, TlsTrustConfig, TlsVerifyError, TLS_LEGACY_VERSION_1_0, TLS_LEGACY_VERSION_1_2,
    TLS_MAX_RECORD_LEN, TLS_RECORD_HEADER_LEN, TLS_REC_ALERT, TLS_REC_APPDATA, TLS_REC_HANDSHAKE,
    TLS_VERSION_1_2, TLS_VERSION_1_3,
};
pub use ws::{
    ws_accept_key, ws_accept_key_bytes, ws_build_client_handshake,
    ws_build_server_handshake_response, ws_parse_server_handshake,
    ws_parse_server_handshake_borrowed, ws_verify_client_handshake_response, WsCloseCode, WsConfig,
    WsError, WsFlowControl, WsFrame, WsMessage, WsOpcode, WsReassembler, WsSession, WsSessionState,
};
