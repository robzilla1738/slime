//! Zero-glue capability RPC (`Http.serve` / `Cap.Remote`) with `.slime.iface.json` SHA-256
//! compatibility handshake over binary wire (`SRPC`), JSON, HTTP/1.1, HTTP/2, or loopback.
//!
//! `S08` adds the versioned `SRP2` distributed RPC engine under [`protocol`], [`transport`],
//! [`recording`], and [`fault_proxy`].

/// Deterministic TCP fault-injection proxy mirroring W05's network fault classes.
pub mod fault_proxy;
/// Versioned `SRP2` wire protocol, TLV schema evolution, deadlines, cancellation, and fencing.
pub mod protocol;
/// Unified cross-machine trace recording (`SLMDRP01`) and offline deterministic replay.
pub mod recording;
/// Durable idempotency store, local/remote endpoint switcher, TCP server/client, and streaming.
pub mod transport;

pub use fault_proxy::{FaultProxy, FaultProxyConfig, FaultStats, InterceptAction, ProxyFault};
pub use protocol::{
    check_schema_compat, now_unix_ms, CancellationToken, Deadline, FrameKind, IdempotencyClass,
    LinkStage, OwnershipLedger, OwnershipRecord, OwnershipTransfer, RpcV2Error, RpcV2Request,
    RpcV2Response, SchemaVersion, StreamFrame, TraceContext, VersionedMessage,
    FEATURE_OPTIONAL_MASK, FEATURE_OPT_OWNERSHIP, FEATURE_OPT_TRACE, FEATURE_REQUIRED_MASK,
    MAX_FRAME_BYTES, PROTOCOL_V2_MAGIC, PROTOCOL_V2_VERSION,
};
pub use recording::{
    verify_and_replay_offline, NodeTraceLog, ReplayVerdict, TraceCollector, TraceEvent,
    TraceEventKind, UnifiedRecording, MAX_RECORDING_BYTES, MAX_RECORDING_EVENTS, RECORDING_MAGIC,
    RECORDING_VERSION,
};
pub use transport::{
    CallContext, ClientConfig, DedupLookup, HandlerDecisionMeta, HandlerOutput, IdempotencyStore,
    PendingDedupGuard, ProviderEndpoint, RetryPolicy, RpcV2Client, RpcV2Server, StreamHandler,
    TcpRpcServer, UnaryHandler,
};

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::crypto::{base64_encode, sha256};
use crate::http1::{Http1Config, Http1Request, Http1Response};
use crate::http2::{H2Connection, H2Error};

/// 4-byte binary wire magic prefix for Slime capability RPC envelopes.
pub const RPC_MAGIC: [u8; 4] = *b"SRPC";

/// SHA-256 digest of a canonical `.slime.iface.json` contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IfaceDigest(pub [u8; 32]);

impl IfaceDigest {
    /// Compute the canonical interface digest from `.slime.iface.json` bytes.
    pub fn from_iface_json(iface_json: &[u8]) -> Self {
        Self(sha256(iface_json))
    }

    /// Return lowercase hex digest string.
    pub fn to_hex(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(64);
        for b in self.0 {
            s.push(HEX[(b >> 4) as usize] as char);
            s.push(HEX[(b & 0xf) as usize] as char);
        }
        s
    }
}

/// Binary/JSON capability RPC request envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcEnvelope {
    /// Correlation request ID (for HTTP/2 or pipelined multiplexing).
    pub request_id: u64,
    /// Client's `.slime.iface.json` SHA-256 digest.
    pub iface_digest: IfaceDigest,
    /// Target capability/method name (e.g. `OrderService.create_order`).
    pub method: String,
    /// Optional idempotency key header.
    pub idempotency_key: Option<String>,
    /// Optional bearer auth token.
    pub auth_token: Option<String>,
    /// Serialized argument payload.
    pub payload: Vec<u8>,
}

impl RpcEnvelope {
    /// Encode as a compact big-endian binary `SRPC` wire frame.
    pub fn encode_binary(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.method.len() + self.payload.len());
        out.extend_from_slice(&RPC_MAGIC);
        out.extend_from_slice(&self.request_id.to_be_bytes());
        out.extend_from_slice(&self.iface_digest.0);
        push_bytes(&mut out, self.method.as_bytes());
        let idem = self.idempotency_key.as_deref().unwrap_or("");
        push_bytes(&mut out, idem.as_bytes());
        let tok = self.auth_token.as_deref().unwrap_or("");
        push_bytes(&mut out, tok.as_bytes());
        push_bytes(&mut out, &self.payload);
        out
    }

    /// Decode a binary `SRPC` wire frame.
    pub fn decode_binary(buf: &[u8]) -> Result<Self, RpcError> {
        if buf.len() < 44 || buf[0..4] != RPC_MAGIC {
            return Err(RpcError::BadFrame("missing SRPC magic"));
        }
        let mut id_b = [0u8; 8];
        id_b.copy_from_slice(&buf[4..12]);
        let request_id = u64::from_be_bytes(id_b);
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&buf[12..44]);
        let mut pos = 44usize;
        let method_b = take_bytes(buf, &mut pos)?;
        let method = String::from_utf8(method_b.to_vec())
            .map_err(|_| RpcError::BadFrame("non-UTF8 method"))?;
        let idem_b = take_bytes(buf, &mut pos)?;
        let idempotency_key = if idem_b.is_empty() {
            None
        } else {
            Some(
                String::from_utf8(idem_b.to_vec())
                    .map_err(|_| RpcError::BadFrame("non-UTF8 idempotency key"))?,
            )
        };
        let tok_b = take_bytes(buf, &mut pos)?;
        let auth_token = if tok_b.is_empty() {
            None
        } else {
            Some(
                String::from_utf8(tok_b.to_vec())
                    .map_err(|_| RpcError::BadFrame("non-UTF8 auth token"))?,
            )
        };
        let payload = take_bytes(buf, &mut pos)?.to_vec();
        if pos != buf.len() {
            return Err(RpcError::BadFrame("trailing bytes in SRPC envelope"));
        }
        Ok(Self {
            request_id,
            iface_digest: IfaceDigest(digest),
            method,
            idempotency_key,
            auth_token,
            payload,
        })
    }

    /// Encode this RPC envelope as a compact JSON object (base64 payload).
    pub fn encode_json(&self) -> String {
        let idem = match &self.idempotency_key {
            Some(k) => json_quote(k),
            None => "null".to_string(),
        };
        let auth = match &self.auth_token {
            Some(t) => json_quote(t),
            None => "null".to_string(),
        };
        format!(
            "{{\"id\":{},\"iface\":{},\"method\":{},\"idempotency_key\":{},\"auth_token\":{},\"payload\":{}}}",
            self.request_id,
            json_quote(&self.iface_digest.to_hex()),
            json_quote(&self.method),
            idem,
            auth,
            json_quote(&base64_encode(&self.payload)),
        )
    }

    /// Decode a JSON RPC request envelope produced by [`Self::encode_json`].
    pub fn decode_json(input: &str) -> Result<Self, RpcError> {
        let fields = parse_json_object(input)?;
        let request_id = fields
            .get("id")
            .and_then(|v| v.as_u64())
            .ok_or(RpcError::BadFrame("missing JSON id"))?;
        let iface_hex = fields
            .get("iface")
            .and_then(JsonVal::as_str)
            .ok_or(RpcError::BadFrame("missing JSON iface"))?;
        let iface_digest = parse_digest_hex(iface_hex)?;
        let method = fields
            .get("method")
            .and_then(JsonVal::as_str)
            .ok_or(RpcError::BadFrame("missing JSON method"))?
            .to_string();
        let idempotency_key = match fields.get("idempotency_key") {
            Some(JsonVal::Str(s)) => Some(s.clone()),
            Some(JsonVal::Null) | None => None,
            _ => return Err(RpcError::BadFrame("invalid JSON idempotency_key")),
        };
        let auth_token = match fields.get("auth_token") {
            Some(JsonVal::Str(s)) => Some(s.clone()),
            Some(JsonVal::Null) | None => None,
            _ => return Err(RpcError::BadFrame("invalid JSON auth_token")),
        };
        let payload_b64 = fields
            .get("payload")
            .and_then(JsonVal::as_str)
            .ok_or(RpcError::BadFrame("missing JSON payload"))?;
        let payload =
            base64_decode(payload_b64).ok_or(RpcError::BadFrame("invalid base64 JSON payload"))?;
        Ok(Self {
            request_id,
            iface_digest,
            method,
            idempotency_key,
            auth_token,
            payload,
        })
    }

    /// Encode this RPC envelope as an HTTP/1.1 POST request, rejecting invalid method tokens.
    pub fn to_http1_bytes(&self) -> Result<Vec<u8>, RpcError> {
        if self.method.is_empty() || self.method.bytes().any(|b| b <= 0x20 || b >= 0x7f) {
            return Err(RpcError::BadFrame("invalid HTTP/1.1 RPC method token"));
        }
        let body = self.encode_binary();
        let mut req = format!(
            "POST /__slime_rpc/{} HTTP/1.1\r\nHost: local\r\nContent-Type: application/x-slime-rpc\r\nContent-Length: {}\r\n\r\n",
            self.method,
            body.len()
        )
        .into_bytes();
        req.extend_from_slice(&body);
        Ok(req)
    }
}

/// Typed `Result<Vec<u8>, RpcError>` RPC response envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcResponse {
    /// Matching correlation request ID.
    pub request_id: u64,
    /// Server interface digest echoed for client verification.
    pub server_digest: IfaceDigest,
    /// Typed result payload.
    pub result: Result<Vec<u8>, RpcError>,
}

impl RpcResponse {
    /// Encode as a binary `SRPC` response frame.
    pub fn encode_binary(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&RPC_MAGIC);
        out.extend_from_slice(&self.request_id.to_be_bytes());
        out.extend_from_slice(&self.server_digest.0);
        match &self.result {
            Ok(bytes) => {
                out.push(0);
                push_bytes(&mut out, bytes);
            }
            Err(err) => {
                out.push(1);
                push_bytes(&mut out, err.code().as_bytes());
                push_bytes(&mut out, err.to_string().as_bytes());
            }
        }
        out
    }

    /// Decode a binary `SRPC` response frame.
    pub fn decode_binary(buf: &[u8]) -> Result<Self, RpcError> {
        if buf.len() < 45 || buf[0..4] != RPC_MAGIC {
            return Err(RpcError::BadFrame("missing SRPC response magic"));
        }
        let mut id_b = [0u8; 8];
        id_b.copy_from_slice(&buf[4..12]);
        let request_id = u64::from_be_bytes(id_b);
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&buf[12..44]);
        let tag = buf[44];
        let mut pos = 45usize;
        let result = match tag {
            0 => Ok(take_bytes(buf, &mut pos)?.to_vec()),
            1 => {
                let code = String::from_utf8(take_bytes(buf, &mut pos)?.to_vec())
                    .map_err(|_| RpcError::BadFrame("non-UTF8 error code"))?;
                let msg = String::from_utf8(take_bytes(buf, &mut pos)?.to_vec())
                    .map_err(|_| RpcError::BadFrame("non-UTF8 error msg"))?;
                Err(RpcError::Remote { code, message: msg })
            }
            _ => return Err(RpcError::BadFrame("unknown SRPC result tag")),
        };
        if pos != buf.len() {
            return Err(RpcError::BadFrame("trailing bytes in SRPC response"));
        }
        Ok(Self {
            request_id,
            server_digest: IfaceDigest(digest),
            result,
        })
    }

    /// Encode this RPC response as a compact JSON object (base64 ok payload).
    pub fn encode_json(&self) -> String {
        match &self.result {
            Ok(bytes) => format!(
                "{{\"id\":{},\"iface\":{},\"ok\":{}}}",
                self.request_id,
                json_quote(&self.server_digest.to_hex()),
                json_quote(&base64_encode(bytes)),
            ),
            Err(err) => format!(
                "{{\"id\":{},\"iface\":{},\"err_code\":{},\"err_msg\":{}}}",
                self.request_id,
                json_quote(&self.server_digest.to_hex()),
                json_quote(err.code()),
                json_quote(&err.to_string()),
            ),
        }
    }

    /// Decode a JSON RPC response produced by [`Self::encode_json`].
    pub fn decode_json(input: &str) -> Result<Self, RpcError> {
        let fields = parse_json_object(input)?;
        let request_id = fields
            .get("id")
            .and_then(|v| v.as_u64())
            .ok_or(RpcError::BadFrame("missing JSON id"))?;
        let iface_hex = fields
            .get("iface")
            .and_then(JsonVal::as_str)
            .ok_or(RpcError::BadFrame("missing JSON iface"))?;
        let server_digest = parse_digest_hex(iface_hex)?;
        let result = if let Some(ok_b64) = fields.get("ok").and_then(JsonVal::as_str) {
            Ok(base64_decode(ok_b64).ok_or(RpcError::BadFrame("invalid base64 JSON ok"))?)
        } else {
            let code = fields
                .get("err_code")
                .and_then(JsonVal::as_str)
                .ok_or(RpcError::BadFrame("missing JSON ok/err_code"))?
                .to_string();
            let message = fields
                .get("err_msg")
                .and_then(JsonVal::as_str)
                .ok_or(RpcError::BadFrame("missing JSON err_msg"))?
                .to_string();
            Err(RpcError::Remote { code, message })
        };
        Ok(Self {
            request_id,
            server_digest,
            result,
        })
    }
}

/// RPC transport, compatibility, authorization, and application errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RpcError {
    /// Interface SHA-256 mismatch detected during handshake before method dispatch.
    IncompatibleInterface {
        /// Server interface hex prefix.
        server: String,
        /// Client interface hex prefix.
        client: String,
    },
    /// Unknown RPC method.
    UnknownMethod(String),
    /// Unauthorized request (missing/invalid token).
    Unauthorized,
    /// Malformed wire envelope.
    BadFrame(&'static str),
    /// Backpressure / capacity shed (`503`).
    Overloaded,
    /// Remote application or server error.
    Remote {
        /// Machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
    },
}

impl RpcError {
    /// Short stable error code.
    pub fn code(&self) -> &str {
        match self {
            Self::IncompatibleInterface { .. } => "E_RPC_IFACE_MISMATCH",
            Self::UnknownMethod(_) => "E_RPC_UNKNOWN_METHOD",
            Self::Unauthorized => "E_RPC_UNAUTHORIZED",
            Self::BadFrame(_) => "E_RPC_BAD_FRAME",
            Self::Overloaded => "E_RPC_OVERLOADED",
            Self::Remote { code, .. } => code.as_str(),
        }
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompatibleInterface { server, client } => write!(
                f,
                "interface SHA-256 mismatch: server={server} client={client}"
            ),
            Self::UnknownMethod(m) => write!(f, "unknown RPC method `{m}`"),
            Self::Unauthorized => write!(f, "unauthorized"),
            Self::BadFrame(msg) => write!(f, "bad RPC frame: {msg}"),
            Self::Overloaded => write!(f, "server overloaded"),
            Self::Remote { code, message } => write!(f, "{code}: {message}"),
        }
    }
}

impl std::error::Error for RpcError {}

/// RPC handler callback signature.
pub type RpcHandler = Arc<dyn Fn(&RpcEnvelope) -> Result<Vec<u8>, RpcError> + Send + Sync>;

/// Server-side capability RPC dispatcher verifying `.slime.iface.json` SHA-256 before dispatch.
#[derive(Clone)]
pub struct RpcServer {
    iface_digest: IfaceDigest,
    handlers: BTreeMap<String, RpcHandler>,
}

impl RpcServer {
    /// Construct an RPC server enforcing `iface_digest` compatibility.
    pub fn new(iface_digest: IfaceDigest) -> Self {
        Self {
            iface_digest,
            handlers: BTreeMap::new(),
        }
    }

    /// Register a typed capability method handler.
    pub fn register(&mut self, method: impl Into<String>, handler: RpcHandler) {
        self.handlers.insert(method.into(), handler);
    }

    /// Dispatch a decoded [`RpcEnvelope`], rejecting interface mismatches before calling handlers.
    pub fn dispatch(&self, env: &RpcEnvelope) -> RpcResponse {
        if env.iface_digest != self.iface_digest {
            return RpcResponse {
                request_id: env.request_id,
                server_digest: self.iface_digest,
                result: Err(RpcError::IncompatibleInterface {
                    server: hex_prefix(&self.iface_digest.0),
                    client: hex_prefix(&env.iface_digest.0),
                }),
            };
        }
        let Some(handler) = self.handlers.get(&env.method) else {
            return RpcResponse {
                request_id: env.request_id,
                server_digest: self.iface_digest,
                result: Err(RpcError::UnknownMethod(env.method.clone())),
            };
        };
        RpcResponse {
            request_id: env.request_id,
            server_digest: self.iface_digest,
            result: handler(env),
        }
    }

    /// Dispatch raw binary `SRPC` bytes and return encoded response bytes.
    pub fn dispatch_binary(&self, raw: &[u8]) -> Vec<u8> {
        let resp = match RpcEnvelope::decode_binary(raw) {
            Ok(env) => self.dispatch(&env),
            Err(e) => RpcResponse {
                request_id: 0,
                server_digest: self.iface_digest,
                result: Err(e),
            },
        };
        resp.encode_binary()
    }

    /// Dispatch an HTTP/1.1 RPC POST request.
    pub fn dispatch_http1(&self, raw_http: &[u8], cfg: &Http1Config) -> Http1Response {
        match Http1Request::parse(raw_http, cfg, None) {
            Ok(req) => {
                let body = self.dispatch_binary(&req.body);
                Http1Response::new(200, "OK", body)
            }
            Err(e) => Http1Response::new(400, "Bad Request", e.to_string().into_bytes()),
        }
    }

    /// Dispatch a JSON RPC envelope string and return an encoded JSON response.
    pub fn dispatch_json(&self, raw_json: &str) -> String {
        let resp = match RpcEnvelope::decode_json(raw_json) {
            Ok(env) => self.dispatch(&env),
            Err(e) => RpcResponse {
                request_id: 0,
                server_digest: self.iface_digest,
                result: Err(e),
            },
        };
        resp.encode_json()
    }

    /// Dispatch a binary `SRPC` payload on an HTTP/2 stream, queuing response `HEADERS` + `DATA`.
    pub fn dispatch_h2(
        &self,
        conn: &mut H2Connection,
        stream_id: u32,
        raw_srpc: &[u8],
    ) -> Result<(), H2Error> {
        let body = self.dispatch_binary(raw_srpc);
        let len_s = body.len().to_string();
        conn.send_headers(
            stream_id,
            &[
                (":status", "200"),
                ("content-type", "application/x-slime-rpc"),
                ("content-length", &len_s),
            ],
            false,
            true,
        )?;
        conn.send_data(stream_id, body, true)
    }
}

/// Abstract transport allowing `Cap.Remote` to run over HTTP/1.1, HTTP/2, or in-memory loopback.
pub trait RpcTransport {
    /// Send an encoded `SRPC` request frame and return the encoded response frame.
    fn round_trip(&mut self, request_bytes: &[u8]) -> Result<Vec<u8>, RpcError>;
}

/// Client-side `Cap.Remote` stub enforcing interface SHA-256 compatibility.
pub struct RpcClient<T: RpcTransport> {
    iface_digest: IfaceDigest,
    next_id: u64,
    transport: T,
}

impl<T: RpcTransport> RpcClient<T> {
    /// Construct a client bound to `iface_digest` over `transport`.
    pub fn new(iface_digest: IfaceDigest, transport: T) -> Self {
        Self {
            iface_digest,
            next_id: 1,
            transport,
        }
    }

    /// Invoke a remote capability method, verifying server digest match on response.
    pub fn call(
        &mut self,
        method: &str,
        payload: Vec<u8>,
        idempotency_key: Option<String>,
        auth_token: Option<String>,
    ) -> Result<Vec<u8>, RpcError> {
        let id = self.next_id;
        self.next_id += 1;
        let env = RpcEnvelope {
            request_id: id,
            iface_digest: self.iface_digest,
            method: method.to_string(),
            idempotency_key,
            auth_token,
            payload,
        };
        let resp_bytes = self.transport.round_trip(&env.encode_binary())?;
        let resp = RpcResponse::decode_binary(&resp_bytes)?;
        if resp.request_id != id {
            return Err(RpcError::BadFrame("RPC response request_id mismatch"));
        }
        if resp.server_digest != self.iface_digest {
            return Err(RpcError::IncompatibleInterface {
                server: hex_prefix(&resp.server_digest.0),
                client: hex_prefix(&self.iface_digest.0),
            });
        }
        resp.result
    }
}

/// In-memory loopback transport backed directly by an [`RpcServer`].
pub struct LoopbackRpcTransport {
    server: Arc<RpcServer>,
}

impl LoopbackRpcTransport {
    /// Create a loopback transport targeting `server`.
    pub fn new(server: Arc<RpcServer>) -> Self {
        Self { server }
    }
}

impl RpcTransport for LoopbackRpcTransport {
    fn round_trip(&mut self, request_bytes: &[u8]) -> Result<Vec<u8>, RpcError> {
        Ok(self.server.dispatch_binary(request_bytes))
    }
}

fn push_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn take_bytes<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a [u8], RpcError> {
    if buf.len() < *pos + 4 {
        return Err(RpcError::BadFrame("truncated length prefix"));
    }
    let len = u32::from_be_bytes([buf[*pos], buf[*pos + 1], buf[*pos + 2], buf[*pos + 3]]) as usize;
    *pos += 4;
    let end = pos.checked_add(len).ok_or(RpcError::BadFrame("length overflow"))?;
    if buf.len() < end {
        return Err(RpcError::BadFrame("truncated field payload"));
    }
    let slice = &buf[*pos..end];
    *pos = end;
    Ok(slice)
}

fn hex_prefix(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(16);
    for &b in &digest[..8] {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}

fn parse_digest_hex(hex: &str) -> Result<IfaceDigest, RpcError> {
    if hex.len() != 64 {
        return Err(RpcError::BadFrame("JSON iface digest must be 64 hex chars"));
    }
    let bytes = hex.as_bytes();
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[i * 2]).ok_or(RpcError::BadFrame("invalid hex in digest"))?;
        let lo = hex_nibble(bytes[i * 2 + 1]).ok_or(RpcError::BadFrame("invalid hex in digest"))?;
        *slot = (hi << 4) | lo;
    }
    Ok(IfaceDigest(out))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let total_chunks = bytes.len() / 4;
    for (idx, chunk) in bytes.chunks_exact(4).enumerate() {
        let v0 = b64_val(chunk[0])?;
        let v1 = b64_val(chunk[1])?;
        let v2 = if chunk[2] == b'=' {
            None
        } else {
            Some(b64_val(chunk[2])?)
        };
        let v3 = if chunk[3] == b'=' {
            None
        } else {
            Some(b64_val(chunk[3])?)
        };
        if (v2.is_none() || v3.is_none()) && idx + 1 != total_chunks {
            return None;
        }
        out.push((v0 << 2) | (v1 >> 4));
        match (v2, v3) {
            (Some(a), Some(b)) => {
                out.push((v1 << 4) | (a >> 2));
                out.push((a << 6) | b);
            }
            (Some(a), None) => out.push((v1 << 4) | (a >> 2)),
            (None, None) => {}
            (None, Some(_)) => return None,
        }
    }
    Some(out)
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

enum JsonVal {
    Str(String),
    Num(u64),
    Null,
}

impl JsonVal {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Num(n) => Some(*n),
            _ => None,
        }
    }
}

fn parse_json_object(input: &str) -> Result<BTreeMap<String, JsonVal>, RpcError> {
    let b = input.as_bytes();
    let mut i = 0usize;
    skip_ws(b, &mut i);
    if b.get(i) != Some(&b'{') {
        return Err(RpcError::BadFrame("JSON envelope must be object"));
    }
    i += 1;
    let mut map = BTreeMap::new();
    skip_ws(b, &mut i);
    if b.get(i) == Some(&b'}') {
        i += 1;
        skip_ws(b, &mut i);
        return if i == b.len() {
            Ok(map)
        } else {
            Err(RpcError::BadFrame("trailing bytes after JSON object"))
        };
    }
    loop {
        skip_ws(b, &mut i);
        let key = parse_json_string(b, &mut i)?;
        skip_ws(b, &mut i);
        if b.get(i) != Some(&b':') {
            return Err(RpcError::BadFrame("expected ':' in JSON object"));
        }
        i += 1;
        skip_ws(b, &mut i);
        let val = match b.get(i) {
            Some(b'"') => JsonVal::Str(parse_json_string(b, &mut i)?),
            Some(b'n') => {
                if b.get(i..i + 4) != Some(b"null") {
                    return Err(RpcError::BadFrame("invalid JSON literal"));
                }
                i += 4;
                JsonVal::Null
            }
            Some(d) if d.is_ascii_digit() => {
                let start = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                let s = std::str::from_utf8(&b[start..i])
                    .map_err(|_| RpcError::BadFrame("invalid JSON number"))?;
                let n = s
                    .parse::<u64>()
                    .map_err(|_| RpcError::BadFrame("JSON integer overflow"))?;
                JsonVal::Num(n)
            }
            _ => return Err(RpcError::BadFrame("unsupported JSON value")),
        };
        map.insert(key, val);
        skip_ws(b, &mut i);
        match b.get(i) {
            Some(b',') => i += 1,
            Some(b'}') => {
                i += 1;
                skip_ws(b, &mut i);
                return if i == b.len() {
                    Ok(map)
                } else {
                    Err(RpcError::BadFrame("trailing bytes after JSON object"))
                };
            }
            _ => return Err(RpcError::BadFrame("expected ',' or '}' in JSON object")),
        }
    }
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while let Some(&c) = b.get(*i) {
        if matches!(c, b' ' | b'\n' | b'\r' | b'\t') {
            *i += 1;
        } else {
            break;
        }
    }
}

fn parse_json_string(b: &[u8], i: &mut usize) -> Result<String, RpcError> {
    if b.get(*i) != Some(&b'"') {
        return Err(RpcError::BadFrame("expected JSON string"));
    }
    *i += 1;
    let mut out = String::new();
    while *i < b.len() {
        let c = b[*i];
        if c == b'"' {
            *i += 1;
            return Ok(out);
        }
        if c == b'\\' {
            *i += 1;
            let esc = *b.get(*i).ok_or(RpcError::BadFrame("truncated JSON escape"))?;
            *i += 1;
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{0008}'),
                b'f' => out.push('\u{000c}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let hex = b
                        .get(*i..*i + 4)
                        .ok_or(RpcError::BadFrame("truncated JSON unicode escape"))?;
                    *i += 4;
                    let hex_s = std::str::from_utf8(hex)
                        .map_err(|_| RpcError::BadFrame("invalid JSON unicode escape"))?;
                    let code = u32::from_str_radix(hex_s, 16)
                        .map_err(|_| RpcError::BadFrame("invalid JSON unicode hex"))?;
                    let ch = char::from_u32(code)
                        .ok_or(RpcError::BadFrame("invalid JSON unicode scalar"))?;
                    out.push(ch);
                }
                _ => return Err(RpcError::BadFrame("unknown JSON escape")),
            }
        } else {
            // Decode full UTF-8 character without splitting multibyte sequences.
            let rest = std::str::from_utf8(&b[*i..])
                .map_err(|_| RpcError::BadFrame("invalid UTF-8 in JSON string"))?;
            let ch = rest
                .chars()
                .next()
                .ok_or(RpcError::BadFrame("unterminated JSON string"))?;
            if (ch as u32) < 0x20 {
                return Err(RpcError::BadFrame("unescaped control char in JSON string"));
            }
            out.push(ch);
            *i += ch.len_utf8();
        }
    }
    Err(RpcError::BadFrame("unterminated JSON string"))
}
