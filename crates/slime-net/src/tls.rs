//! TLS 1.3 configuration validation, RFC 8446 record framing matching
//! `runtime/slime-rt-tls/slime_tls.h`, ALPN negotiation, and HTTPS/1.1-over-record helpers.

use std::fmt;
use std::fmt::Write as _;

use crate::http1::{Http1Config, Http1Error, Http1Request, Http1Response};

/// TLS 1.2 wire protocol version (`0x0303`).
pub const TLS_VERSION_1_2: u16 = 0x0303;
/// TLS 1.3 wire protocol version (`0x0304`).
pub const TLS_VERSION_1_3: u16 = 0x0304;
/// RFC 8446 `legacy_record_version` for TLS 1.2/1.3 records (`0x0303`).
pub const TLS_LEGACY_VERSION_1_2: u16 = 0x0303;
/// RFC 8446 `legacy_record_version` accepted on initial ClientHello (`0x0301`).
pub const TLS_LEGACY_VERSION_1_0: u16 = 0x0301;

/// RFC 8446 alert record content type (`21`).
pub const TLS_REC_ALERT: u8 = 21;
/// RFC 8446 handshake record content type (`22`).
pub const TLS_REC_HANDSHAKE: u8 = 22;
/// RFC 8446 application data record content type (`23`).
pub const TLS_REC_APPDATA: u8 = 23;
/// Fixed RFC 8446 record header length in bytes.
pub const TLS_RECORD_HEADER_LEN: usize = 5;
/// Maximum RFC 8446 plaintext fragment length (`16384` bytes).
pub const TLS_MAX_RECORD_LEN: usize = 16_384;

const MAX_SERVER_NAME_LEN: usize = 255;
const MAX_ALPN_PROTO_LEN: usize = 31;

/// TLS validation, framing, ALPN, or wrapped HTTP/1.1 errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TlsError {
    /// Minimum protocol version is unsupported (anything outside TLS 1.2/1.3).
    UnsupportedVersion(u16),
    /// Invalid or missing server name (SNI).
    InvalidServerName(&'static str),
    /// Invalid ALPN protocol list or token.
    InvalidAlpn(&'static str),
    /// Client and server share no mutually supported ALPN protocol.
    AlpnMismatch,
    /// Malformed or truncated TLS record header/payload.
    BadRecord(&'static str),
    /// Record payload exceeded [`TLS_MAX_RECORD_LEN`].
    RecordTooLarge(usize),
    /// Operation requires a completed handshake.
    HandshakeRequired,
    /// Invalid header/request-line field passed to an HTTPS helper.
    InvalidHttpField(&'static str),
    /// Error propagated from HTTP/1.1 parsing inside TLS application records.
    Http1(Http1Error),
}

impl From<Http1Error> for TlsError {
    fn from(err: Http1Error) -> Self {
        Self::Http1(err)
    }
}

impl fmt::Display for TlsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => write!(f, "unsupported TLS version: 0x{v:04x}"),
            Self::InvalidServerName(msg) => write!(f, "invalid TLS server name: {msg}"),
            Self::InvalidAlpn(msg) => write!(f, "invalid ALPN configuration: {msg}"),
            Self::AlpnMismatch => write!(f, "no mutually supported ALPN protocol"),
            Self::BadRecord(msg) => write!(f, "bad TLS record: {msg}"),
            Self::RecordTooLarge(n) => {
                write!(f, "TLS record payload {n} exceeds {TLS_MAX_RECORD_LEN}")
            }
            Self::HandshakeRequired => write!(f, "TLS handshake not completed"),
            Self::InvalidHttpField(msg) => write!(f, "invalid HTTPS request field: {msg}"),
            Self::Http1(err) => write!(f, "HTTPS/1.1 error: {err}"),
        }
    }
}

impl std::error::Error for TlsError {}

/// RFC 8446 record content types supported by `slime_tls.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TlsContentType {
    /// Alert record (`21`).
    Alert = TLS_REC_ALERT,
    /// Handshake record (`22`).
    Handshake = TLS_REC_HANDSHAKE,
    /// Application data record (`23`).
    ApplicationData = TLS_REC_APPDATA,
}

impl TlsContentType {
    /// Decode a wire content-type byte.
    pub fn from_wire(byte: u8) -> Result<Self, TlsError> {
        match byte {
            TLS_REC_ALERT => Ok(Self::Alert),
            TLS_REC_HANDSHAKE => Ok(Self::Handshake),
            TLS_REC_APPDATA => Ok(Self::ApplicationData),
            _ => Err(TlsError::BadRecord("unsupported content type")),
        }
    }
}

/// Borrowed RFC 8446 record view decoded from wire bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TlsRecord<'a> {
    /// Record content type.
    pub content_type: TlsContentType,
    /// Wire `legacy_record_version` (`0x0303` or `0x0301`).
    pub legacy_version: u16,
    /// Record payload slice.
    pub payload: &'a [u8],
}

/// TLS endpoint configuration mirroring `slime_tls_config_t`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsConfig {
    /// Expected SNI / DNS host name (required when `verify_peer` is true).
    pub server_name: String,
    /// Offered ALPN protocols in preference order.
    pub alpn_protocols: Vec<String>,
    /// Require peer certificate and SNI verification.
    pub verify_peer: bool,
    /// Minimum accepted TLS version (`0x0303` or `0x0304`; `< 0x0303` rejected).
    pub min_version: u16,
}

impl Default for TlsConfig {
    fn default() -> Self {
        Self {
            server_name: String::new(),
            alpn_protocols: vec!["h2".to_string(), "http/1.1".to_string()],
            verify_peer: true,
            min_version: TLS_VERSION_1_3,
        }
    }
}

impl TlsConfig {
    /// Validate protocol version, SNI presence/length, and ALPN tokens.
    pub fn validate(&self) -> Result<(), TlsError> {
        if !matches!(self.min_version, TLS_VERSION_1_2 | TLS_VERSION_1_3) {
            return Err(TlsError::UnsupportedVersion(self.min_version));
        }
        if self.verify_peer && self.server_name.trim().is_empty() {
            return Err(TlsError::InvalidServerName("SNI required when verify_peer is true"));
        }
        if self.server_name.len() > MAX_SERVER_NAME_LEN {
            return Err(TlsError::InvalidServerName("SNI exceeds 255 bytes"));
        }
        for proto in &self.alpn_protocols {
            validate_alpn_token(proto)?;
        }
        Ok(())
    }
}

/// ALPN negotiation state for a [`TlsSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlpnState {
    /// Handshake has not negotiated a protocol yet.
    Pending,
    /// Negotiated protocol (empty string when neither peer offered ALPN).
    Negotiated(String),
}

/// Stateful TLS session mirroring `slime_tls_session_t` negotiation semantics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsSession {
    /// Validated endpoint configuration.
    pub config: TlsConfig,
    alpn: AlpnState,
    negotiated_version: Option<u16>,
    handshake_done: bool,
}

impl TlsSession {
    /// Construct a session after validating `config`.
    pub fn new(config: TlsConfig) -> Result<Self, TlsError> {
        config.validate()?;
        Ok(Self {
            config,
            alpn: AlpnState::Pending,
            negotiated_version: None,
            handshake_done: false,
        })
    }

    /// Perform client-to-server version and ALPN negotiation matching `slime_tls_loopback_handshake`.
    pub fn handshake(&mut self, server: &mut Self) -> Result<String, TlsError> {
        if self.config.min_version > server.config.min_version {
            return Err(TlsError::UnsupportedVersion(server.config.min_version));
        }
        let proto = negotiate_alpn_owned(&self.config.alpn_protocols, &server.config.alpn_protocols)?;
        let version = server.config.min_version;
        self.negotiated_version = Some(version);
        server.negotiated_version = Some(version);
        self.alpn = AlpnState::Negotiated(proto.clone());
        server.alpn = AlpnState::Negotiated(proto.clone());
        self.handshake_done = true;
        server.handshake_done = true;
        Ok(proto)
    }

    /// True once [`Self::handshake`] has succeeded.
    pub fn is_handshake_done(&self) -> bool {
        self.handshake_done
    }

    /// Negotiated TLS version, if the handshake completed.
    pub fn negotiated_version(&self) -> Option<u16> {
        self.negotiated_version
    }

    /// Current ALPN state.
    pub fn alpn_state(&self) -> &AlpnState {
        &self.alpn
    }

    /// Negotiated ALPN protocol string, if the handshake completed.
    pub fn negotiated_alpn(&self) -> Option<&str> {
        match &self.alpn {
            AlpnState::Pending => None,
            AlpnState::Negotiated(proto) => Some(proto.as_str()),
        }
    }

    /// Encode application plaintext into one or more RFC 8446 application-data records.
    pub fn encode_app_data(&self, payload: &[u8]) -> Result<Vec<u8>, TlsError> {
        if !self.handshake_done {
            return Err(TlsError::HandshakeRequired);
        }
        Ok(encode_appdata_records(payload))
    }

    /// Decode consecutive RFC 8446 application-data records from `buf`.
    pub fn decode_app_data(&self, buf: &[u8]) -> Result<(Vec<u8>, usize), TlsError> {
        if !self.handshake_done {
            return Err(TlsError::HandshakeRequired);
        }
        decode_https_records(buf)
    }
}

/// Select the first protocol in `server_protos` also offered by `client_protos` (RFC 7301 §3.2).
pub fn negotiate_alpn(client_protos: &[&str], server_protos: &[&str]) -> Result<String, TlsError> {
    if client_protos.is_empty() && server_protos.is_empty() {
        return Ok(String::new());
    }
    for &p in client_protos {
        validate_alpn_token(p)?;
    }
    for &p in server_protos {
        validate_alpn_token(p)?;
    }
    if client_protos.is_empty() || server_protos.is_empty() {
        return Err(TlsError::AlpnMismatch);
    }
    server_protos
        .iter()
        .find(|s| client_protos.contains(s))
        .map(|s| (*s).to_string())
        .ok_or(TlsError::AlpnMismatch)
}

/// Encode a single RFC 8446 record with `legacy_record_version = 0x0303`.
pub fn encode_tls_record(content_type: TlsContentType, payload: &[u8]) -> Result<Vec<u8>, TlsError> {
    if payload.len() > TLS_MAX_RECORD_LEN {
        return Err(TlsError::RecordTooLarge(payload.len()));
    }
    let len = u16::try_from(payload.len()).map_err(|_| TlsError::RecordTooLarge(payload.len()))?;
    let mut out = Vec::with_capacity(TLS_RECORD_HEADER_LEN + payload.len());
    out.push(content_type as u8);
    out.extend_from_slice(&TLS_LEGACY_VERSION_1_2.to_be_bytes());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Decode one RFC 8446 record from `buf`, returning `(record, bytes_consumed)`.
pub fn decode_tls_record(buf: &[u8]) -> Result<(TlsRecord<'_>, usize), TlsError> {
    if buf.len() < TLS_RECORD_HEADER_LEN {
        return Err(TlsError::BadRecord("truncated header"));
    }
    let content_type = TlsContentType::from_wire(buf[0])?;
    let legacy_version = u16::from_be_bytes([buf[1], buf[2]]);
    if !matches!(legacy_version, TLS_LEGACY_VERSION_1_2 | TLS_LEGACY_VERSION_1_0) {
        return Err(TlsError::BadRecord("unsupported legacy record version"));
    }
    let length = usize::from(u16::from_be_bytes([buf[3], buf[4]]));
    if length > TLS_MAX_RECORD_LEN {
        return Err(TlsError::RecordTooLarge(length));
    }
    if buf.len() - TLS_RECORD_HEADER_LEN < length {
        return Err(TlsError::BadRecord("truncated payload"));
    }
    let end = TLS_RECORD_HEADER_LEN + length;
    Ok((
        TlsRecord {
            content_type,
            legacy_version,
            payload: &buf[TLS_RECORD_HEADER_LEN..end],
        },
        end,
    ))
}

/// Encode an HTTP/1.1 request into one or more RFC 8446 application-data records.
pub fn encode_https_request(
    method: &str,
    target: &str,
    host: &str,
    body: &[u8],
) -> Result<Vec<u8>, TlsError> {
    validate_http_field(method, "method")?;
    validate_http_field(target, "target")?;
    validate_http_field(host, "host")?;
    let mut head = String::new();
    let _ = write!(head, "{method} {target} HTTP/1.1\r\nHost: {host}\r\n");
    if !body.is_empty() {
        let _ = write!(head, "Content-Length: {}\r\n", body.len());
    }
    head.push_str("Connection: close\r\n\r\n");
    let mut raw = head.into_bytes();
    raw.extend_from_slice(body);
    Ok(encode_appdata_records(&raw))
}

/// Encode an [`Http1Response`] into one or more RFC 8446 application-data records.
pub fn encode_https_response(response: &Http1Response) -> Vec<u8> {
    encode_appdata_records(&response.encode())
}

/// Decode consecutive RFC 8446 `ApplicationData` records into plaintext bytes.
pub fn decode_https_records(buf: &[u8]) -> Result<(Vec<u8>, usize), TlsError> {
    if buf.is_empty() {
        return Err(TlsError::BadRecord("empty record stream"));
    }
    let mut plaintext = Vec::new();
    let mut offset = 0;
    while offset < buf.len() {
        let (rec, used) = decode_tls_record(&buf[offset..])?;
        if rec.content_type != TlsContentType::ApplicationData {
            return Err(TlsError::BadRecord("expected application data record"));
        }
        plaintext.extend_from_slice(rec.payload);
        offset += used;
    }
    Ok((plaintext, offset))
}

/// Parse an HTTP/1.1 request from decoded TLS application plaintext.
pub fn decode_https_request<'a>(
    plaintext: &'a [u8],
    cfg: &Http1Config,
) -> Result<Http1Request<'a>, TlsError> {
    Ok(Http1Request::parse(plaintext, cfg, None)?)
}

/// Parse an HTTP/1.1 response from decoded TLS application plaintext.
pub fn decode_https_response(
    plaintext: &[u8],
    cfg: &Http1Config,
) -> Result<(Http1Response, usize), TlsError> {
    Ok(Http1Response::parse(plaintext, cfg)?)
}

fn negotiate_alpn_owned(client_protos: &[String], server_protos: &[String]) -> Result<String, TlsError> {
    let client: Vec<&str> = client_protos.iter().map(String::as_str).collect();
    let server: Vec<&str> = server_protos.iter().map(String::as_str).collect();
    negotiate_alpn(&client, &server)
}

fn validate_alpn_token(proto: &str) -> Result<(), TlsError> {
    if proto.is_empty() {
        return Err(TlsError::InvalidAlpn("protocol token must not be empty"));
    }
    if proto.len() > MAX_ALPN_PROTO_LEN {
        return Err(TlsError::InvalidAlpn("protocol token exceeds 31 bytes"));
    }
    Ok(())
}

fn validate_http_field(value: &str, name: &'static str) -> Result<(), TlsError> {
    if value.is_empty() || value.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(TlsError::InvalidHttpField(name));
    }
    Ok(())
}

fn encode_appdata_records(payload: &[u8]) -> Vec<u8> {
    if payload.is_empty() {
        return vec![TLS_REC_APPDATA, 0x03, 0x03, 0x00, 0x00];
    }
    let chunks = payload.chunks(TLS_MAX_RECORD_LEN);
    let mut out = Vec::with_capacity(payload.len() + chunks.len() * TLS_RECORD_HEADER_LEN);
    for chunk in chunks {
        out.push(TLS_REC_APPDATA);
        out.extend_from_slice(&TLS_LEGACY_VERSION_1_2.to_be_bytes());
        out.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
        out.extend_from_slice(chunk);
    }
    out
}

/// Cryptographic peer-verification failure categories returned by `runtime/slime-rt-tls`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlsVerifyError {
    /// No explicit CA trust root or system trust store configured.
    NoTrustRoots,
    /// Certificate chain does not terminate at a trusted root CA.
    UntrustedCa,
    /// Certificate `notAfter` timestamp has passed.
    Expired,
    /// Certificate `notBefore` timestamp is in the future.
    NotYetValid,
    /// Peer hostname/IP did not match certificate SAN or CN.
    HostnameMismatch,
    /// Server private key does not match leaf certificate.
    CertKeyMismatch,
}

/// Strict client trust-root configuration (verification cannot be disabled).
///
/// Cryptographic TLS 1.2/1.3 handshakes and X.509 chain validation execute in
/// `runtime/slime-rt-tls/slime_tls.c` backed by OpenSSL; record framing alone
/// never qualifies HTTPS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsTrustConfig {
    /// Optional explicit PEM CA bundle path.
    pub ca_pem_path: Option<String>,
    /// Whether system trust roots are loaded.
    pub use_system_roots: bool,
    /// Expected DNS hostname or IPv4/IPv6 literal verified against SAN/CN.
    pub server_name: String,
    /// Minimum accepted TLS version (`TLS_VERSION_1_2` or `TLS_VERSION_1_3`).
    pub min_version: u16,
}

impl TlsTrustConfig {
    /// Validates that explicit trust roots, SNI, and TLS >= 1.2 are all configured.
    pub fn validate(&self) -> Result<(), TlsVerifyError> {
        if self.ca_pem_path.as_deref().unwrap_or("").is_empty() && !self.use_system_roots {
            return Err(TlsVerifyError::NoTrustRoots);
        }
        if self.server_name.trim().is_empty() {
            return Err(TlsVerifyError::HostnameMismatch);
        }
        if !matches!(self.min_version, TLS_VERSION_1_2 | TLS_VERSION_1_3) {
            return Err(TlsVerifyError::UntrustedCa);
        }
        Ok(())
    }
}

/// Strict RFC 6125 DNS hostname / IP-literal matcher (exact or single-label leftmost wildcard).
/// Rejects partial wildcards (`a*.example.com`), multi-wildcards (`*.*.example.com`),
/// and empty names.
pub fn verify_hostname(pattern: &str, host: &str) -> bool {
    let pat = pattern.trim().to_ascii_lowercase();
    let tgt = host.trim().to_ascii_lowercase();
    if pat.is_empty() || tgt.is_empty() {
        return false;
    }
    if tgt.parse::<std::net::IpAddr>().is_ok() {
        return pat == tgt;
    }
    if let Some(rest) = pat.strip_prefix("*.") {
        if rest.is_empty() || rest.contains('*') || !rest.contains('.') {
            return false;
        }
        let Some(suffix) = tgt.strip_suffix(rest) else {
            return false;
        };
        if let Some(label) = suffix.strip_suffix('.') {
            return !label.is_empty() && !label.contains('.');
        }
        return false;
    }
    !pat.contains('*') && pat == tgt
}

/// Tracks atomic certificate-rotation epochs without restarting a listener.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TlsRotationEpoch {
    epoch: u64,
    active_serial_hex: String,
}

impl TlsRotationEpoch {
    /// Creates an initial epoch with `serial_hex`.
    pub fn new(serial_hex: impl Into<String>) -> Self {
        Self {
            epoch: 1,
            active_serial_hex: serial_hex.into(),
        }
    }

    /// Advances the active cert epoch after OpenSSL validates the new cert+key pair.
    pub fn rotate(&mut self, next_serial_hex: impl Into<String>) -> u64 {
        self.epoch = self.epoch.saturating_add(1);
        self.active_serial_hex = next_serial_hex.into();
        self.epoch
    }

    /// Active rotation epoch number.
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Active certificate serial number in hex.
    pub fn active_serial_hex(&self) -> &str {
        &self.active_serial_hex
    }
}
