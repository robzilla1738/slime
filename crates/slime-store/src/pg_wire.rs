//! Pure safe-Rust PostgreSQL wire protocol v3 codec, RFC 7677 `SCRAM-SHA-256`,
//! and Extended Query TCP client (zero external crates, `#![forbid(unsafe_code)]`).

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::db_iface::{
    CancelToken, DbCursor, DbDialect, DbErr, DbErrorCode, DbProvider, DbRow, DbValue,
};
use crate::migrate::{plan_migration, FieldType, SchemaField, SchemaPlan, StructSchema};

/// PostgreSQL wire protocol errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PgError {
    /// Network or stream I/O failure.
    Io(String),
    /// Server rejected or malformed a wire frame.
    Protocol(String),
    /// Authentication / SCRAM verification failure.
    Auth(String),
    /// Server returned an `ErrorResponse` message.
    Server(String),
    /// TLS negotiation or certificate verification failure.
    Tls(String),
    /// Deadline or statement/pool timeout expired.
    Timeout(String),
    /// Live catalog schema diverged from the expected [`StructSchema`].
    SchemaDrift(String),
    /// Connection broke after `COMMIT` bytes hit the wire; outcome must be reconciled.
    CommitUncertain(String),
    /// Caller cancelled an active streaming portal cursor.
    Cancelled(String),
}

impl fmt::Display for PgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) => write!(f, "PG I/O error: {m}"),
            Self::Protocol(m) => write!(f, "PG protocol error: {m}"),
            Self::Auth(m) => write!(f, "PG auth error: {m}"),
            Self::Server(m) => write!(f, "PG server error: {m}"),
            Self::Tls(m) => write!(f, "PG TLS error: {m}"),
            Self::Timeout(m) => write!(f, "PG timeout: {m}"),
            Self::SchemaDrift(m) => write!(f, "PG schema drift: {m}"),
            Self::CommitUncertain(m) => write!(f, "PG commit outcome uncertain: {m}"),
            Self::Cancelled(m) => write!(f, "PG cancelled: {m}"),
        }
    }
}

impl std::error::Error for PgError {}

impl From<PgError> for DbErr {
    fn from(e: PgError) -> Self {
        match e {
            PgError::Io(m) => DbErr::new(DbErrorCode::Io, m),
            PgError::Protocol(m) => DbErr::new(DbErrorCode::InvalidSql, m),
            PgError::Auth(m) | PgError::Tls(m) => DbErr::new(DbErrorCode::PermissionDenied, m),
            PgError::Server(m) => {
                let lo = m.to_ascii_lowercase();
                if lo.contains("duplicate key") || lo.contains("unique constraint") {
                    DbErr::new(DbErrorCode::UniqueConflict, m)
                } else if lo.contains("null value") || lo.contains("not-null") {
                    DbErr::new(DbErrorCode::NullViolation, m)
                } else if lo.contains("constraint") {
                    DbErr::new(DbErrorCode::Constraint, m)
                } else if lo.contains("cancel") {
                    DbErr::new(DbErrorCode::Cancelled, m)
                } else if lo.contains("timeout") {
                    DbErr::new(DbErrorCode::TimedOut, m)
                } else {
                    DbErr::new(DbErrorCode::InvalidSql, m)
                }
            }
            PgError::Timeout(m) => DbErr::new(DbErrorCode::TimedOut, m),
            PgError::SchemaDrift(m) => DbErr::new(DbErrorCode::SchemaMismatch, m),
            PgError::CommitUncertain(m) => DbErr::new(DbErrorCode::CommitUncertain, m),
            PgError::Cancelled(m) => DbErr::new(DbErrorCode::Cancelled, m),
        }
    }
}

/// Frontend-to-backend PostgreSQL v3 messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrontendMsg {
    /// Protocol v3.0 startup packet (`user`, `database`).
    Startup {
        /// Database role name.
        user: String,
        /// Target database name.
        database: String,
    },
    /// `PasswordMessage` for cleartext or MD5 authentication.
    Password(String),
    /// `SASLInitialResponse` carrying `SCRAM-SHA-256` client-first message.
    SaslInitial {
        /// SASL mechanism name (e.g. `"SCRAM-SHA-256"`).
        mechanism: String,
        /// Initial client proof payload.
        data: Vec<u8>,
    },
    /// `SASLResponse` carrying `SCRAM-SHA-256` client-final message.
    SaslResponse(Vec<u8>),
    /// Extended Query `Parse` (`statement`, `query`, parameter OIDs).
    Parse {
        /// Prepared statement name (empty for unnamed).
        statement: String,
        /// SQL command string.
        query: String,
        /// Optional PostgreSQL type OIDs.
        param_oids: Vec<u32>,
    },
    /// Extended Query `Bind`.
    Bind {
        /// Portal name (empty for unnamed).
        portal: String,
        /// Prepared statement name (empty for unnamed).
        statement: String,
        /// Parameter values (`None` = SQL `NULL`, text-encoded UTF-8).
        params: Vec<Option<Vec<u8>>>,
        /// Result format codes (`0` = text, `1` = binary).
        result_formats: Vec<i16>,
    },
    /// Extended Query `Describe` (`b'P'` portal or `b'S'` statement).
    Describe {
        /// Target kind (`b'P'` or `b'S'`).
        kind: u8,
        /// Portal or statement name.
        name: String,
    },
    /// Extended Query `Execute`.
    Execute {
        /// Portal name.
        portal: String,
        /// Maximum row count (`0` = unlimited).
        max_rows: u32,
    },
    /// Extended Query `Close` (`b'P'` portal or `b'S'` statement).
    Close {
        /// Target kind (`b'P'` or `b'S'`).
        kind: u8,
        /// Portal or statement name.
        name: String,
    },
    /// Extended Query `Flush` (`H`).
    Flush,
    /// `COPY FROM STDIN` payload chunk (`d`).
    CopyData(Vec<u8>),
    /// `COPY FROM STDIN` end marker (`c`).
    CopyDone,
    /// `COPY FROM STDIN` abort marker (`f`).
    CopyFail(String),
    /// Extended Query `Sync`.
    Sync,
    /// Graceful disconnect `Terminate`.
    Terminate,
    /// PostgreSQL `SSLRequest` negotiation packet (`80877103`).
    SslRequest,
    /// Out-of-band query cancellation request (`80877102`).
    CancelRequest {
        /// Backend process ID received in `BackendKeyData`.
        process_id: i32,
        /// Secret cancel key received in `BackendKeyData`.
        secret_key: i32,
    },
}

impl FrontendMsg {
    /// Serializes this frontend message into exact PostgreSQL v3 wire bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Startup { user, database } => {
                let mut body = Vec::new();
                body.extend_from_slice(&196608u32.to_be_bytes()); // v3.0
                push_cstr(&mut body, "user");
                push_cstr(&mut body, user);
                push_cstr(&mut body, "database");
                push_cstr(&mut body, database);
                body.push(0);
                out.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes());
                out.extend_from_slice(&body);
            }
            Self::Password(pw) => {
                let mut body = Vec::new();
                push_cstr(&mut body, pw);
                push_tagged(&mut out, b'p', &body);
            }
            Self::SaslInitial { mechanism, data } => {
                let mut body = Vec::new();
                push_cstr(&mut body, mechanism);
                body.extend_from_slice(&(data.len() as i32).to_be_bytes());
                body.extend_from_slice(data);
                push_tagged(&mut out, b'p', &body);
            }
            Self::SaslResponse(data) => push_tagged(&mut out, b'p', data),
            Self::Parse {
                statement,
                query,
                param_oids,
            } => {
                let mut body = Vec::new();
                push_cstr(&mut body, statement);
                push_cstr(&mut body, query);
                body.extend_from_slice(&(param_oids.len() as u16).to_be_bytes());
                for &oid in param_oids {
                    body.extend_from_slice(&oid.to_be_bytes());
                }
                push_tagged(&mut out, b'P', &body);
            }
            Self::Bind {
                portal,
                statement,
                params,
                result_formats,
            } => {
                let mut body = Vec::new();
                push_cstr(&mut body, portal);
                push_cstr(&mut body, statement);
                body.extend_from_slice(&0u16.to_be_bytes()); // all text params
                body.extend_from_slice(&(params.len() as u16).to_be_bytes());
                for p in params {
                    match p {
                        Some(bytes) => {
                            body.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                            body.extend_from_slice(bytes);
                        }
                        None => body.extend_from_slice(&(-1i32).to_be_bytes()),
                    }
                }
                body.extend_from_slice(&(result_formats.len() as u16).to_be_bytes());
                for &fmt_code in result_formats {
                    body.extend_from_slice(&fmt_code.to_be_bytes());
                }
                push_tagged(&mut out, b'B', &body);
            }
            Self::Describe { kind, name } => {
                let mut body = Vec::new();
                body.push(*kind);
                push_cstr(&mut body, name);
                push_tagged(&mut out, b'D', &body);
            }
            Self::Execute { portal, max_rows } => {
                let mut body = Vec::new();
                push_cstr(&mut body, portal);
                body.extend_from_slice(&max_rows.to_be_bytes());
                push_tagged(&mut out, b'E', &body);
            }
            Self::Close { kind, name } => {
                let mut body = Vec::new();
                body.push(*kind);
                push_cstr(&mut body, name);
                push_tagged(&mut out, b'C', &body);
            }
            Self::Flush => push_tagged(&mut out, b'H', &[]),
            Self::CopyData(data) => push_tagged(&mut out, b'd', data),
            Self::CopyDone => push_tagged(&mut out, b'c', &[]),
            Self::CopyFail(reason) => {
                let mut body = Vec::new();
                push_cstr(&mut body, reason);
                push_tagged(&mut out, b'f', &body);
            }
            Self::Sync => push_tagged(&mut out, b'S', &[]),
            Self::Terminate => push_tagged(&mut out, b'X', &[]),
            Self::SslRequest => {
                out.extend_from_slice(&8u32.to_be_bytes());
                out.extend_from_slice(&80877103u32.to_be_bytes());
            }
            Self::CancelRequest {
                process_id,
                secret_key,
            } => {
                out.extend_from_slice(&16u32.to_be_bytes());
                out.extend_from_slice(&80877102u32.to_be_bytes());
                out.extend_from_slice(&process_id.to_be_bytes());
                out.extend_from_slice(&secret_key.to_be_bytes());
            }
        }
        out
    }
}

/// Column description entry returned in `RowDescription`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgFieldDesc {
    /// Column name.
    pub name: String,
    /// PostgreSQL type OID.
    pub type_oid: u32,
    /// Format code (`0` = text, `1` = binary).
    pub format: i16,
}

/// Backend-to-frontend PostgreSQL v3 messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendMsg {
    /// Authentication succeeded (`R` code 0).
    AuthOk,
    /// Server requests cleartext password (`R` code 3).
    AuthCleartext,
    /// Server requests MD5 password with 4-byte salt (`R` code 5).
    AuthMd5([u8; 4]),
    /// Server offers SASL mechanisms (`R` code 10).
    AuthSasl(Vec<String>),
    /// Server sends SCRAM challenge (`R` code 11).
    AuthSaslContinue(Vec<u8>),
    /// Server sends SCRAM verifier (`R` code 12).
    AuthSaslFinal(Vec<u8>),
    /// Extended Query `ParseComplete` (`1`).
    ParseComplete,
    /// Extended Query `BindComplete` (`2`).
    BindComplete,
    /// Extended Query `NoData` (`n`).
    NoData,
    /// Extended Query `EmptyQueryResponse` (`I`).
    EmptyQueryResponse,
    /// Extended Query `CloseComplete` (`3`).
    CloseComplete,
    /// Extended Query `PortalSuspended` (`s`).
    PortalSuspended,
    /// Extended Query `ParameterDescription` (`t`).
    ParameterDescription(Vec<u32>),
    /// Result schema metadata (`T`).
    RowDescription(Vec<PgFieldDesc>),
    /// Single row (`D`), each column `None` for SQL `NULL`.
    DataRow(Vec<Option<Vec<u8>>>),
    /// Statement completion tag (`C`).
    CommandComplete(String),
    /// Transaction readiness (`Z`: `b'I'` idle, `b'T'` tx, `b'E'` error).
    ReadyForQuery(u8),
    /// Backend `ParameterStatus` (`S`) runtime setting (e.g. `server_version`).
    ParameterStatus {
        /// Parameter name.
        name: String,
        /// Parameter value.
        value: String,
    },
    /// Backend cancellation key data (`K`).
    BackendKeyData {
        /// Backend process ID.
        process_id: i32,
        /// Secret cancel key.
        secret_key: i32,
    },
    /// Non-fatal backend `NoticeResponse` (`N`).
    NoticeResponse(String),
    /// `COPY FROM STDIN` negotiation response (`G`).
    CopyInResponse,
    /// Server error message (`E`).
    ErrorResponse(String),
}

impl BackendMsg {
    /// Serializes this backend message (used by servers & mock loopback tests).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::AuthOk => push_tagged(&mut out, b'R', &0u32.to_be_bytes()),
            Self::AuthCleartext => push_tagged(&mut out, b'R', &3u32.to_be_bytes()),
            Self::AuthMd5(salt) => {
                let mut b = 5u32.to_be_bytes().to_vec();
                b.extend_from_slice(salt);
                push_tagged(&mut out, b'R', &b);
            }
            Self::AuthSasl(mechs) => {
                let mut b = 10u32.to_be_bytes().to_vec();
                for m in mechs {
                    push_cstr(&mut b, m);
                }
                b.push(0);
                push_tagged(&mut out, b'R', &b);
            }
            Self::AuthSaslContinue(data) => {
                let mut b = 11u32.to_be_bytes().to_vec();
                b.extend_from_slice(data);
                push_tagged(&mut out, b'R', &b);
            }
            Self::AuthSaslFinal(data) => {
                let mut b = 12u32.to_be_bytes().to_vec();
                b.extend_from_slice(data);
                push_tagged(&mut out, b'R', &b);
            }
            Self::ParseComplete => push_tagged(&mut out, b'1', &[]),
            Self::BindComplete => push_tagged(&mut out, b'2', &[]),
            Self::NoData => push_tagged(&mut out, b'n', &[]),
            Self::EmptyQueryResponse => push_tagged(&mut out, b'I', &[]),
            Self::CloseComplete => push_tagged(&mut out, b'3', &[]),
            Self::PortalSuspended => push_tagged(&mut out, b's', &[]),
            Self::ParameterDescription(oids) => {
                let mut b = (oids.len() as u16).to_be_bytes().to_vec();
                for &oid in oids {
                    b.extend_from_slice(&oid.to_be_bytes());
                }
                push_tagged(&mut out, b't', &b);
            }
            Self::RowDescription(fields) => {
                let mut b = (fields.len() as u16).to_be_bytes().to_vec();
                for f in fields {
                    push_cstr(&mut b, &f.name);
                    b.extend_from_slice(&0u32.to_be_bytes()); // table OID
                    b.extend_from_slice(&0u16.to_be_bytes()); // attr num
                    b.extend_from_slice(&f.type_oid.to_be_bytes());
                    b.extend_from_slice(&(-1i16).to_be_bytes()); // typlen
                    b.extend_from_slice(&(-1i32).to_be_bytes()); // typmod
                    b.extend_from_slice(&f.format.to_be_bytes());
                }
                push_tagged(&mut out, b'T', &b);
            }
            Self::DataRow(cols) => {
                let mut b = (cols.len() as u16).to_be_bytes().to_vec();
                for c in cols {
                    match c {
                        Some(bytes) => {
                            b.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                            b.extend_from_slice(bytes);
                        }
                        None => b.extend_from_slice(&(-1i32).to_be_bytes()),
                    }
                }
                push_tagged(&mut out, b'D', &b);
            }
            Self::CommandComplete(tag) => {
                let mut b = Vec::new();
                push_cstr(&mut b, tag);
                push_tagged(&mut out, b'C', &b);
            }
            Self::ReadyForQuery(status) => push_tagged(&mut out, b'Z', &[*status]),
            Self::ParameterStatus { name, value } => {
                let mut b = Vec::new();
                push_cstr(&mut b, name);
                push_cstr(&mut b, value);
                push_tagged(&mut out, b'S', &b);
            }
            Self::BackendKeyData {
                process_id,
                secret_key,
            } => {
                let mut b = Vec::with_capacity(8);
                b.extend_from_slice(&process_id.to_be_bytes());
                b.extend_from_slice(&secret_key.to_be_bytes());
                push_tagged(&mut out, b'K', &b);
            }
            Self::NoticeResponse(msg) => {
                let mut b = vec![b'M'];
                push_cstr(&mut b, msg);
                b.push(0);
                push_tagged(&mut out, b'N', &b);
            }
            Self::CopyInResponse => {
                push_tagged(&mut out, b'G', &[0u8, 0u8, 0u8]);
            }
            Self::ErrorResponse(msg) => {
                let mut b = vec![b'M'];
                push_cstr(&mut b, msg);
                b.push(0);
                push_tagged(&mut out, b'E', &b);
            }
        }
        out
    }

    /// Reads one backend frame from `stream` (capped at 16 MiB).
    pub fn read_from<R: Read>(stream: &mut R) -> Result<Self, PgError> {
        let mut hdr = [0u8; 5];
        stream
            .read_exact(&mut hdr)
            .map_err(|e| PgError::Io(e.to_string()))?;
        let tag = hdr[0];
        let total = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
        if !(4..=16 * 1024 * 1024).contains(&total) {
            return Err(PgError::Protocol(format!("invalid PG frame length {total}")));
        }
        let mut body = vec![0u8; total - 4];
        stream
            .read_exact(&mut body)
            .map_err(|e| PgError::Io(e.to_string()))?;
        match tag {
            b'R' => {
                let code = read_u32(&body, 0)?;
                match code {
                    0 => Ok(Self::AuthOk),
                    3 => Ok(Self::AuthCleartext),
                    5 => {
                        let salt = body
                            .get(4..8)
                            .ok_or_else(|| PgError::Protocol("short MD5 salt".into()))?;
                        Ok(Self::AuthMd5(salt.try_into().expect("4B")))
                    }
                    10 => {
                        let mut cur = &body[4..];
                        let mut mechs = Vec::new();
                        while !cur.is_empty() && cur[0] != 0 {
                            let (s, rest) = read_cstr(cur)?;
                            mechs.push(s);
                            cur = rest;
                        }
                        Ok(Self::AuthSasl(mechs))
                    }
                    11 => Ok(Self::AuthSaslContinue(body[4..].to_vec())),
                    12 => Ok(Self::AuthSaslFinal(body[4..].to_vec())),
                    other => Err(PgError::Auth(format!("unsupported PG auth code {other}"))),
                }
            }
            b'1' => Ok(Self::ParseComplete),
            b'2' => Ok(Self::BindComplete),
            b'n' => Ok(Self::NoData),
            b'I' => Ok(Self::EmptyQueryResponse),
            b'3' => Ok(Self::CloseComplete),
            b's' => Ok(Self::PortalSuspended),
            b't' => {
                let count = read_u16(&body, 0)? as usize;
                let mut oids = Vec::with_capacity(count.min(4096));
                for i in 0..count {
                    oids.push(read_u32(&body, 2 + i * 4)?);
                }
                Ok(Self::ParameterDescription(oids))
            }
            b'T' => {
                let count = read_u16(&body, 0)? as usize;
                let mut cur = &body[2..];
                let mut fields = Vec::with_capacity(count.min(4096));
                for _ in 0..count {
                    let (name, rest) = read_cstr(cur)?;
                    if rest.len() < 18 {
                        return Err(PgError::Protocol("truncated RowDescription".into()));
                    }
                    let type_oid = u32::from_be_bytes(rest[6..10].try_into().expect("4B"));
                    let format = i16::from_be_bytes(rest[16..18].try_into().expect("2B"));
                    fields.push(PgFieldDesc { name, type_oid, format });
                    cur = &rest[18..];
                }
                Ok(Self::RowDescription(fields))
            }
            b'D' => {
                let count = read_u16(&body, 0)? as usize;
                let mut cur = &body[2..];
                let mut cols = Vec::with_capacity(count.min(4096));
                for _ in 0..count {
                    let len = i32::from_be_bytes(
                        cur.get(..4)
                            .ok_or_else(|| PgError::Protocol("truncated DataRow len".into()))?
                            .try_into()
                            .expect("4B"),
                    );
                    cur = &cur[4..];
                    if len == -1 {
                        cols.push(None);
                    } else if len < -1 {
                        return Err(PgError::Protocol(format!("invalid negative DataRow len {len}")));
                    } else {
                        let ulen = len as usize;
                        let val = cur
                            .get(..ulen)
                            .ok_or_else(|| PgError::Protocol("truncated DataRow val".into()))?
                            .to_vec();
                        cols.push(Some(val));
                        cur = &cur[ulen..];
                    }
                }
                Ok(Self::DataRow(cols))
            }
            b'C' => Ok(Self::CommandComplete(read_cstr(&body)?.0)),
            b'Z' => Ok(Self::ReadyForQuery(
                *body
                    .first()
                    .ok_or_else(|| PgError::Protocol("empty ReadyForQuery".into()))?,
            )),
            b'S' => {
                let (name, rest) = read_cstr(&body)?;
                let (value, _) = read_cstr(rest)?;
                Ok(Self::ParameterStatus { name, value })
            }
            b'K' => {
                if body.len() != 8 {
                    return Err(PgError::Protocol("invalid BackendKeyData length".into()));
                }
                Ok(Self::BackendKeyData {
                    process_id: i32::from_be_bytes(body[0..4].try_into().expect("4B")),
                    secret_key: i32::from_be_bytes(body[4..8].try_into().expect("4B")),
                })
            }
            b'N' => Ok(Self::NoticeResponse(read_error_or_notice_msg(&body)?)),
            b'G' => Ok(Self::CopyInResponse),
            b'E' => Ok(Self::ErrorResponse(read_error_or_notice_msg(&body)?)),
            other => Err(PgError::Protocol(format!("unexpected backend tag `{}`", other as char))),
        }
    }
}

/// Reads one frontend startup or tagged message from a TCP stream (used by mock servers).
pub fn read_startup<R: Read>(stream: &mut R) -> Result<(String, String), PgError> {
    let mut len_b = [0u8; 4];
    stream
        .read_exact(&mut len_b)
        .map_err(|e| PgError::Io(e.to_string()))?;
    let total = u32::from_be_bytes(len_b) as usize;
    if !(8..=65536).contains(&total) {
        return Err(PgError::Protocol("invalid startup length".into()));
    }
    let mut body = vec![0u8; total - 4];
    stream
        .read_exact(&mut body)
        .map_err(|e| PgError::Io(e.to_string()))?;
    let mut cur = &body[4..];
    let mut user = String::new();
    let mut db = String::new();
    while !cur.is_empty() && cur[0] != 0 {
        let (k, r1) = read_cstr(cur)?;
        let (v, r2) = read_cstr(r1)?;
        if k == "user" {
            user = v;
        } else if k == "database" {
            db = v;
        }
        cur = r2;
    }
    Ok((user, db))
}

/// Reads one tagged frontend message `(tag, body)` from a stream.
pub fn read_frontend_raw<R: Read>(stream: &mut R) -> Result<(u8, Vec<u8>), PgError> {
    let mut hdr = [0u8; 5];
    stream
        .read_exact(&mut hdr)
        .map_err(|e| PgError::Io(e.to_string()))?;
    let total = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    if !(4..=16 * 1024 * 1024).contains(&total) {
        return Err(PgError::Protocol("invalid frontend frame len".into()));
    }
    let mut body = vec![0u8; total - 4];
    stream
        .read_exact(&mut body)
        .map_err(|e| PgError::Io(e.to_string()))?;
    Ok((hdr[0], body))
}

/// Canonical PostgreSQL type OID constants used for typed bind/decode.
pub const OID_BOOL: u32 = 16;
/// PostgreSQL `BYTEA` type OID.
pub const OID_BYTEA: u32 = 17;
/// PostgreSQL `INT8` (`BIGINT`) type OID.
pub const OID_INT8: u32 = 20;
/// PostgreSQL `INT2` (`SMALLINT`) type OID.
pub const OID_INT2: u32 = 21;
/// PostgreSQL `INT4` (`INTEGER`) type OID.
pub const OID_INT4: u32 = 23;
/// PostgreSQL `TEXT` type OID.
pub const OID_TEXT: u32 = 25;
/// PostgreSQL `FLOAT4` (`REAL`) type OID.
pub const OID_FLOAT4: u32 = 700;
/// PostgreSQL `FLOAT8` (`DOUBLE PRECISION`) type OID.
pub const OID_FLOAT8: u32 = 701;

/// TLS requirement policy for PostgreSQL connections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SslMode {
    /// Do not send `SSLRequest` (loopback tests or trusted local Unix socket).
    Disable,
    /// Require TLS upgrade (`SSLRequest` -> `'S'`).
    Require,
    /// Require TLS and verify server certificate chain against configured CA.
    VerifyCa,
    /// Require TLS, verify certificate chain, and verify server hostname (SAN/CN).
    VerifyFull,
}

/// TLS verification settings passed to [`PgTlsConnector`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgTlsConfig {
    /// Expected DNS hostname or IP literal for verification (`VerifyFull`).
    pub server_name: Option<String>,
    /// Explicit CA certificate bundle path (`VerifyCa` / `VerifyFull`).
    pub ca_cert_path: Option<PathBuf>,
    /// Enforce TLS 1.3 minimum protocol version when true (else TLS 1.2+).
    pub min_tls_v13: bool,
}

/// Trait implemented by external verified TLS transports (e.g. rustls/OpenSSL wrapper)
/// so `slime-store` remains `#![forbid(unsafe_code)]` with zero mandatory TLS dependencies.
pub trait PgTlsConnector {
    /// Upgrades a connected TCP stream after PostgreSQL replied `'S'` to `SSLRequest`.
    fn connect_tls(
        &self,
        stream: TcpStream,
        cfg: &PgTlsConfig,
    ) -> Result<Box<dyn PgReadWrite>, PgError>;
}

/// Object-safe bidirectional stream trait used by [`PgClient`] and [`PgPool`].
pub trait PgReadWrite: Read + Write + Send {}
impl<T: Read + Write + Send> PgReadWrite for T {}

/// Configuration for [`PgClient::connect_with_config`] and [`PgPool`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgConnectConfig {
    /// Host:port address string.
    pub addr: String,
    /// Database role name.
    pub user: String,
    /// SCRAM-SHA-256 password.
    pub password: String,
    /// Target database name.
    pub database: String,
    /// TLS policy.
    pub ssl_mode: SslMode,
    /// Optional TLS verification configuration.
    pub tls_config: Option<PgTlsConfig>,
    /// Optional server-side `statement_timeout` applied immediately after connect (ms).
    pub statement_timeout_ms: Option<u64>,
    /// Optional TCP read/write timeout (ms).
    pub io_timeout_ms: Option<u64>,
    /// Maximum connection attempts for [`PgClient::connect_with_retry`].
    pub connect_retries: u32,
    /// Base backoff delay between connection retries (ms).
    pub retry_backoff_ms: u64,
}

/// Typed query parameter bound with explicit PostgreSQL type OID.
#[derive(Clone, Debug, PartialEq)]
pub enum PgParam {
    /// SQL `NULL`, optionally carrying an explicit PostgreSQL type OID.
    Null(Option<u32>),
    /// `BOOLEAN`.
    Bool(bool),
    /// `SMALLINT`.
    I16(i16),
    /// `INTEGER`.
    I32(i32),
    /// `BIGINT`.
    I64(i64),
    /// `REAL`.
    F32(f32),
    /// `DOUBLE PRECISION`.
    F64(f64),
    /// UTF-8 `TEXT`.
    Text(String),
    /// Raw `BYTEA` (encoded as PostgreSQL `\x...` hex).
    Bytea(Vec<u8>),
}

impl PgParam {
    /// Returns the PostgreSQL type OID (`0` if untyped `NULL`).
    pub fn oid(&self) -> u32 {
        match self {
            Self::Null(oid) => oid.unwrap_or(0),
            Self::Bool(_) => OID_BOOL,
            Self::I16(_) => OID_INT2,
            Self::I32(_) => OID_INT4,
            Self::I64(_) => OID_INT8,
            Self::F32(_) => OID_FLOAT4,
            Self::F64(_) => OID_FLOAT8,
            Self::Text(_) => OID_TEXT,
            Self::Bytea(_) => OID_BYTEA,
        }
    }

    /// Encodes the parameter value using PostgreSQL text format (`None` for SQL `NULL`).
    pub fn encode_text(&self) -> Option<Vec<u8>> {
        match self {
            Self::Null(_) => None,
            Self::Bool(v) => Some(if *v { b"t".to_vec() } else { b"f".to_vec() }),
            Self::I16(v) => Some(v.to_string().into_bytes()),
            Self::I32(v) => Some(v.to_string().into_bytes()),
            Self::I64(v) => Some(v.to_string().into_bytes()),
            Self::F32(v) => Some(format_pg_float(f64::from(*v)).into_bytes()),
            Self::F64(v) => Some(format_pg_float(*v).into_bytes()),
            Self::Text(s) => Some(s.as_bytes().to_vec()),
            Self::Bytea(b) => Some(encode_pg_bytea_hex(b).into_bytes()),
        }
    }
}

/// Typed decoded value from a PostgreSQL `DataRow` column (text or binary format).
#[derive(Clone, Debug, PartialEq)]
pub enum PgValue {
    /// SQL `NULL`.
    Null,
    /// `BOOLEAN`.
    Bool(bool),
    /// `SMALLINT`.
    I16(i16),
    /// `INTEGER`.
    I32(i32),
    /// `BIGINT`.
    I64(i64),
    /// `REAL`.
    F32(f32),
    /// `DOUBLE PRECISION`.
    F64(f64),
    /// UTF-8 `TEXT`.
    Text(String),
    /// Raw `BYTEA`.
    Bytea(Vec<u8>),
}

impl PgValue {
    /// Decodes a single column value using `desc.type_oid` and `desc.format` (`0` = text, `1` = binary).
    pub fn decode(desc: &PgFieldDesc, raw: Option<&[u8]>) -> Result<Self, PgError> {
        let Some(bytes) = raw else {
            return Ok(Self::Null);
        };
        if desc.format == 1 {
            return decode_binary_value(desc.type_oid, bytes);
        }
        decode_text_value(desc.type_oid, bytes)
    }
}

fn format_pg_float(v: f64) -> String {
    if v.is_nan() {
        "NaN".into()
    } else if v.is_infinite() {
        if v.is_sign_positive() {
            "Infinity".into()
        } else {
            "-Infinity".into()
        }
    } else {
        format!("{v}")
    }
}

fn encode_pg_bytea_hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(2 + data.len() * 2);
    s.push_str("\\x");
    for &b in data {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}

fn decode_pg_bytea_hex(s: &str) -> Result<Vec<u8>, PgError> {
    let Some(hex) = s.strip_prefix("\\x") else {
        return Ok(s.as_bytes().to_vec());
    };
    if hex.len() % 2 != 0 {
        return Err(PgError::Protocol("odd-length bytea hex".into()));
    }
    let hb = |b: u8| -> Result<u8, PgError> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            b'A'..=b'F' => Ok(b - b'A' + 10),
            _ => Err(PgError::Protocol("invalid bytea hex digit".into())),
        }
    };
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        out.push((hb(pair[0])? << 4) | hb(pair[1])?);
    }
    Ok(out)
}

fn decode_text_value(oid: u32, bytes: &[u8]) -> Result<PgValue, PgError> {
    let s = std::str::from_utf8(bytes)
        .map_err(|_| PgError::Protocol("non-UTF-8 text column".into()))?;
    match oid {
        OID_BOOL => match s {
            "t" | "true" | "1" => Ok(PgValue::Bool(true)),
            "f" | "false" | "0" => Ok(PgValue::Bool(false)),
            _ => Err(PgError::Protocol(format!("invalid bool value `{s}`"))),
        },
        OID_INT2 => s
            .parse::<i16>()
            .map(PgValue::I16)
            .map_err(|_| PgError::Protocol(format!("invalid int2 `{s}`"))),
        OID_INT4 => s
            .parse::<i32>()
            .map(PgValue::I32)
            .map_err(|_| PgError::Protocol(format!("invalid int4 `{s}`"))),
        OID_INT8 => s
            .parse::<i64>()
            .map(PgValue::I64)
            .map_err(|_| PgError::Protocol(format!("invalid int8 `{s}`"))),
        OID_FLOAT4 => parse_pg_f64(s).map(|v| PgValue::F32(v as f32)),
        OID_FLOAT8 => parse_pg_f64(s).map(PgValue::F64),
        OID_BYTEA => decode_pg_bytea_hex(s).map(PgValue::Bytea),
        _ => Ok(PgValue::Text(s.to_owned())),
    }
}

fn parse_pg_f64(s: &str) -> Result<f64, PgError> {
    match s {
        "NaN" => Ok(f64::NAN),
        "Infinity" => Ok(f64::INFINITY),
        "-Infinity" => Ok(f64::NEG_INFINITY),
        _ => s
            .parse::<f64>()
            .map_err(|_| PgError::Protocol(format!("invalid float `{s}`"))),
    }
}

fn decode_binary_value(oid: u32, bytes: &[u8]) -> Result<PgValue, PgError> {
    match oid {
        OID_BOOL if bytes.len() == 1 => Ok(PgValue::Bool(bytes[0] != 0)),
        OID_INT2 if bytes.len() == 2 => Ok(PgValue::I16(i16::from_be_bytes([bytes[0], bytes[1]]))),
        OID_INT4 if bytes.len() == 4 => Ok(PgValue::I32(i32::from_be_bytes(
            bytes.try_into().expect("4B"),
        ))),
        OID_INT8 if bytes.len() == 8 => Ok(PgValue::I64(i64::from_be_bytes(
            bytes.try_into().expect("8B"),
        ))),
        OID_FLOAT4 if bytes.len() == 4 => Ok(PgValue::F32(f32::from_be_bytes(
            bytes.try_into().expect("4B"),
        ))),
        OID_FLOAT8 if bytes.len() == 8 => Ok(PgValue::F64(f64::from_be_bytes(
            bytes.try_into().expect("8B"),
        ))),
        OID_BYTEA => Ok(PgValue::Bytea(bytes.to_vec())),
        OID_TEXT => std::str::from_utf8(bytes)
            .map(|s| PgValue::Text(s.to_owned()))
            .map_err(|_| PgError::Protocol("non-UTF-8 binary TEXT".into())),
        _ => Ok(PgValue::Bytea(bytes.to_vec())),
    }
}

/// SQL transaction isolation levels supported by [`PgClient::begin_isolation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PgIsolation {
    /// `READ COMMITTED`.
    ReadCommitted,
    /// `REPEATABLE READ`.
    RepeatableRead,
    /// `SERIALIZABLE`.
    Serializable,
}

/// Result returned by [`PgClient::execute_extended`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgQueryResult {
    /// Column metadata.
    pub fields: Vec<PgFieldDesc>,
    /// Returned rows.
    pub rows: Vec<Vec<Option<Vec<u8>>>>,
    /// Server `CommandComplete` tag (e.g. `"SELECT 1"`).
    pub command_tag: String,
}

/// Extended Query PostgreSQL v3 client using `SCRAM-SHA-256`, generic over any `Read + Write` stream.
pub struct PgClient<S: Read + Write = TcpStream> {
    stream: S,
    backend_pid: i32,
    backend_secret: i32,
    ready_state: u8,
    server_params: BTreeMap<String, String>,
    broken: bool,
}

impl PgClient<TcpStream> {
    /// Connects to `addr`, authenticates using `SCRAM-SHA-256`, and waits for `ReadyForQuery`.
    pub fn connect_scram(
        addr: impl ToSocketAddrs,
        user: &str,
        password: &str,
        database: &str,
    ) -> Result<Self, PgError> {
        let stream = TcpStream::connect(addr).map_err(|e| PgError::Io(e.to_string()))?;
        Self::handshake_scram(stream, user, password, database)
    }

    /// Sets socket read and write timeouts on the underlying TCP connection.
    pub fn set_io_timeout(&self, timeout: Option<Duration>) -> Result<(), PgError> {
        self.stream
            .set_read_timeout(timeout)
            .map_err(|e| PgError::Io(e.to_string()))?;
        self.stream
            .set_write_timeout(timeout)
            .map_err(|e| PgError::Io(e.to_string()))
    }
}

impl PgClient<Box<dyn PgReadWrite>> {
    /// Connects using [`PgConnectConfig`], enforcing `SSLRequest` + TLS verification rules.
    pub fn connect_with_config(
        cfg: &PgConnectConfig,
        tls: Option<&dyn PgTlsConnector>,
    ) -> Result<Self, PgError> {
        let validated_tls = match cfg.ssl_mode {
            SslMode::Disable => None,
            mode @ (SslMode::Require | SslMode::VerifyCa | SslMode::VerifyFull) => {
                let tls_cfg = cfg
                    .tls_config
                    .as_ref()
                    .ok_or_else(|| PgError::Tls("TLS config required for sslmode".into()))?;
                if matches!(mode, SslMode::VerifyCa | SslMode::VerifyFull)
                    && tls_cfg.ca_cert_path.is_none()
                {
                    return Err(PgError::Tls(
                        "ca_cert_path required for verify-ca/verify-full".into(),
                    ));
                }
                if mode == SslMode::VerifyFull
                    && tls_cfg.server_name.as_deref().unwrap_or("").is_empty()
                {
                    return Err(PgError::Tls("server_name required for verify-full".into()));
                }
                let connector = tls.ok_or_else(|| {
                    PgError::Tls("no PgTlsConnector supplied for TLS mode".into())
                })?;
                Some((tls_cfg, connector))
            }
        };
        let mut tcp = TcpStream::connect(&cfg.addr).map_err(|e| PgError::Io(e.to_string()))?;
        if let Some(ms) = cfg.io_timeout_ms {
            let dur = Some(Duration::from_millis(ms));
            tcp.set_read_timeout(dur).map_err(|e| PgError::Io(e.to_string()))?;
            tcp.set_write_timeout(dur).map_err(|e| PgError::Io(e.to_string()))?;
        }
        let stream: Box<dyn PgReadWrite> = match validated_tls {
            None => Box::new(tcp),
            Some((tls_cfg, connector)) => {
                tcp.write_all(&FrontendMsg::SslRequest.encode())
                    .map_err(|e| PgError::Io(e.to_string()))?;
                let mut reply = [0u8; 1];
                tcp.read_exact(&mut reply)
                    .map_err(|e| PgError::Io(e.to_string()))?;
                match reply[0] {
                    b'S' => connector.connect_tls(tcp, tls_cfg)?,
                    b'N' => return Err(PgError::Tls("server refused SSLRequest ('N')".into())),
                    other => {
                        return Err(PgError::Protocol(format!(
                            "unexpected SSLRequest response byte 0x{other:02x}"
                        )));
                    }
                }
            }
        };
        let mut client = Self::handshake_scram(stream, &cfg.user, &cfg.password, &cfg.database)?;
        if let Some(ms) = cfg.statement_timeout_ms {
            client.set_statement_timeout_ms(ms)?;
        }
        Ok(client)
    }

    /// Reconnect helper with bounded exponential backoff (safe only for initial connect / idempotent retry).
    pub fn connect_with_retry(
        cfg: &PgConnectConfig,
        tls: Option<&dyn PgTlsConnector>,
    ) -> Result<Self, PgError> {
        let attempts = cfg.connect_retries.max(1);
        let mut last_err = None;
        for attempt in 0..attempts {
            match Self::connect_with_config(cfg, tls) {
                Ok(c) => return Ok(c),
                Err(e @ (PgError::Auth(_) | PgError::Tls(_) | PgError::SchemaDrift(_))) => {
                    return Err(e);
                }
                Err(e) => {
                    last_err = Some(e);
                    if attempt + 1 < attempts && cfg.retry_backoff_ms > 0 {
                        let shift = attempt.min(5);
                        std::thread::sleep(Duration::from_millis(
                            cfg.retry_backoff_ms.saturating_mul(1u64 << shift),
                        ));
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| PgError::Io("connect failed".into())))
    }
}

impl<S: Read + Write> PgClient<S> {
    /// Performs PostgreSQL v3 `Startup` + `SCRAM-SHA-256` handshake over any connected stream.
    pub fn handshake_scram(
        mut stream: S,
        user: &str,
        password: &str,
        database: &str,
    ) -> Result<Self, PgError> {
        stream
            .write_all(
                &FrontendMsg::Startup {
                    user: user.to_owned(),
                    database: database.to_owned(),
                }
                .encode(),
            )
            .map_err(|e| PgError::Io(e.to_string()))?;

        let client_nonce = generate_client_nonce()?;
        let mut scram = ScramClient::new(user, password, &client_nonce);
        #[derive(PartialEq, Eq)]
        enum ScramState {
            Init,
            SentFirst,
            SentFinal,
            ServerVerified,
            Authed,
        }
        let mut state = ScramState::Init;
        let mut backend_pid = 0i32;
        let mut backend_secret = 0i32;
        let mut server_params = BTreeMap::new();
        loop {
            match BackendMsg::read_from(&mut stream)? {
                BackendMsg::AuthSasl(mechs) if state == ScramState::Init => {
                    if !mechs.iter().any(|m| m == "SCRAM-SHA-256") {
                        return Err(PgError::Auth("server does not offer SCRAM-SHA-256".into()));
                    }
                    let msg = FrontendMsg::SaslInitial {
                        mechanism: "SCRAM-SHA-256".to_owned(),
                        data: scram.client_first_message().into_bytes(),
                    };
                    stream.write_all(&msg.encode()).map_err(|e| PgError::Io(e.to_string()))?;
                    state = ScramState::SentFirst;
                }
                BackendMsg::AuthSaslContinue(data) if state == ScramState::SentFirst => {
                    let s = std::str::from_utf8(&data)
                        .map_err(|_| PgError::Auth("non-UTF-8 SCRAM server-first".into()))?;
                    let reply = scram.handle_server_first(s)?;
                    stream
                        .write_all(&FrontendMsg::SaslResponse(reply.into_bytes()).encode())
                        .map_err(|e| PgError::Io(e.to_string()))?;
                    state = ScramState::SentFinal;
                }
                BackendMsg::AuthSaslFinal(data) if state == ScramState::SentFinal => {
                    let s = std::str::from_utf8(&data)
                        .map_err(|_| PgError::Auth("non-UTF-8 SCRAM server-final".into()))?;
                    scram.verify_server_final(s)?;
                    state = ScramState::ServerVerified;
                }
                BackendMsg::AuthOk if state == ScramState::ServerVerified => {
                    state = ScramState::Authed;
                }
                BackendMsg::ParameterStatus { name, value } => {
                    server_params.insert(name, value);
                }
                BackendMsg::BackendKeyData {
                    process_id,
                    secret_key,
                } => {
                    backend_pid = process_id;
                    backend_secret = secret_key;
                }
                BackendMsg::NoticeResponse(_) => {}
                BackendMsg::ReadyForQuery(ready_state) if state == ScramState::Authed => {
                    return Ok(Self {
                        stream,
                        backend_pid,
                        backend_secret,
                        ready_state,
                        server_params,
                        broken: false,
                    });
                }
                BackendMsg::ErrorResponse(e) => return Err(PgError::Server(e)),
                other => return Err(PgError::Auth(format!("unexpected auth state/msg: {other:?}"))),
            }
        }
    }

    /// Returns `(process_id, secret_key)` from `BackendKeyData` for out-of-band cancellation.
    pub fn backend_key(&self) -> (i32, i32) {
        (self.backend_pid, self.backend_secret)
    }

    /// Returns last `ReadyForQuery` transaction status byte (`b'I'`, `b'T'`, or `b'E'`).
    pub fn ready_state(&self) -> u8 {
        self.ready_state
    }

    /// Returns server `ParameterStatus` values observed on connect/queries.
    pub fn server_params(&self) -> &BTreeMap<String, String> {
        &self.server_params
    }

    /// Returns whether an I/O or protocol error invalidated this connection.
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// Sends an out-of-band PostgreSQL `CancelRequest` on a fresh TCP connection.
    pub fn cancel_query(&self, addr: impl ToSocketAddrs) -> Result<(), PgError> {
        if self.backend_pid == 0 {
            return Err(PgError::Protocol("server did not provide BackendKeyData".into()));
        }
        let mut cancel_stream = TcpStream::connect(addr).map_err(|e| PgError::Io(e.to_string()))?;
        cancel_stream
            .write_all(
                &FrontendMsg::CancelRequest {
                    process_id: self.backend_pid,
                    secret_key: self.backend_secret,
                }
                .encode(),
            )
            .map_err(|e| PgError::Io(e.to_string()))?;
        let _ = cancel_stream.flush();
        Ok(())
    }

    /// Executes one parameterized query via Extended Query protocol (untyped raw text params).
    pub fn execute_extended(
        &mut self,
        query: &str,
        params: &[Option<Vec<u8>>],
    ) -> Result<PgQueryResult, PgError> {
        self.execute_extended_inner(query, &[], params, 0)
    }

    /// Executes one query with typed [`PgParam`] values and explicit PostgreSQL type OIDs.
    pub fn execute_params(
        &mut self,
        query: &str,
        params: &[PgParam],
    ) -> Result<PgQueryResult, PgError> {
        let oids: Vec<u32> = params.iter().map(PgParam::oid).collect();
        let encoded: Vec<Option<Vec<u8>>> = params.iter().map(PgParam::encode_text).collect();
        self.execute_extended_inner(query, &oids, &encoded, 0)
    }

    /// Executes a typed query and decodes every column into [`PgValue`].
    pub fn query_typed(
        &mut self,
        query: &str,
        params: &[PgParam],
        result_format: i16,
    ) -> Result<Vec<Vec<PgValue>>, PgError> {
        let oids: Vec<u32> = params.iter().map(PgParam::oid).collect();
        let encoded: Vec<Option<Vec<u8>>> = params.iter().map(PgParam::encode_text).collect();
        let res = self.execute_extended_inner(query, &oids, &encoded, result_format)?;
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            if row.len() != res.fields.len() {
                return Err(PgError::Protocol("DataRow column count mismatch".into()));
            }
            let mut decoded = Vec::with_capacity(row.len());
            for (desc, cell) in res.fields.iter().zip(row.iter()) {
                decoded.push(PgValue::decode(desc, cell.as_deref())?);
            }
            out.push(decoded);
        }
        Ok(out)
    }

    fn execute_extended_inner(
        &mut self,
        query: &str,
        param_oids: &[u32],
        params: &[Option<Vec<u8>>],
        result_format: i16,
    ) -> Result<PgQueryResult, PgError> {
        let is_commit = crate::db_iface::is_commit_sql(query);
        let mut wire = Vec::new();
        wire.extend_from_slice(
            &FrontendMsg::Parse {
                statement: String::new(),
                query: query.to_owned(),
                param_oids: param_oids.to_vec(),
            }
            .encode(),
        );
        wire.extend_from_slice(
            &FrontendMsg::Bind {
                portal: String::new(),
                statement: String::new(),
                params: params.to_vec(),
                result_formats: vec![result_format],
            }
            .encode(),
        );
        wire.extend_from_slice(
            &FrontendMsg::Describe {
                kind: b'P',
                name: String::new(),
            }
            .encode(),
        );
        wire.extend_from_slice(
            &FrontendMsg::Execute {
                portal: String::new(),
                max_rows: 0,
            }
            .encode(),
        );
        wire.extend_from_slice(&FrontendMsg::Sync.encode());
        if let Err(e) = self.stream.write_all(&wire) {
            self.broken = true;
            if is_commit {
                return Err(PgError::CommitUncertain(format!("write failed during COMMIT: {e}")));
            }
            return Err(map_io_timeout(e));
        }
        self.read_until_ready(is_commit)
    }

    fn read_until_ready(&mut self, is_commit: bool) -> Result<PgQueryResult, PgError> {
        let mut fields = Vec::new();
        let mut rows = Vec::new();
        let mut command_tag = String::new();
        let mut err = None;
        loop {
            let msg = match BackendMsg::read_from(&mut self.stream) {
                Ok(m) => m,
                Err(e) => {
                    self.broken = true;
                    if is_commit {
                        return Err(PgError::CommitUncertain(format!("reply lost after COMMIT sent: {e}")));
                    }
                    return Err(e);
                }
            };
            match msg {
                BackendMsg::ParseComplete
                | BackendMsg::BindComplete
                | BackendMsg::NoData
                | BackendMsg::EmptyQueryResponse
                | BackendMsg::CloseComplete
                | BackendMsg::ParameterDescription(_)
                | BackendMsg::PortalSuspended => {}
                BackendMsg::RowDescription(f) => fields = f,
                BackendMsg::DataRow(r) => rows.push(r),
                BackendMsg::ParameterStatus { name, value } => {
                    self.server_params.insert(name, value);
                }
                BackendMsg::NoticeResponse(_) => {}
                BackendMsg::CommandComplete(tag) => command_tag = tag,
                BackendMsg::ErrorResponse(msg) => err = Some(msg),
                BackendMsg::ReadyForQuery(state) => {
                    self.ready_state = state;
                    break;
                }
                other => {
                    self.broken = true;
                    let pe = PgError::Protocol(format!("unexpected query msg: {other:?}"));
                    if is_commit {
                        return Err(PgError::CommitUncertain(pe.to_string()));
                    }
                    return Err(pe);
                }
            }
        }
        if let Some(msg) = err {
            return Err(PgError::Server(msg));
        }
        Ok(PgQueryResult {
            fields,
            rows,
            command_tag,
        })
    }

    /// Parses and caches a named prepared statement on the server.
    pub fn prepare_stmt(
        &mut self,
        name: &str,
        query: &str,
        param_oids: &[u32],
    ) -> Result<(), PgError> {
        let mut wire = FrontendMsg::Parse {
            statement: name.to_owned(),
            query: query.to_owned(),
            param_oids: param_oids.to_vec(),
        }
        .encode();
        wire.extend_from_slice(&FrontendMsg::Sync.encode());
        if let Err(e) = self.stream.write_all(&wire) {
            self.broken = true;
            return Err(map_io_timeout(e));
        }
        self.read_until_ready(false).map(|_| ())
    }

    /// Executes a previously prepared statement with typed [`PgParam`] values.
    pub fn execute_prepared(
        &mut self,
        name: &str,
        params: &[PgParam],
        result_format: i16,
    ) -> Result<PgQueryResult, PgError> {
        let encoded: Vec<Option<Vec<u8>>> = params.iter().map(PgParam::encode_text).collect();
        let mut wire = FrontendMsg::Bind {
            portal: String::new(),
            statement: name.to_owned(),
            params: encoded,
            result_formats: vec![result_format],
        }
        .encode();
        wire.extend_from_slice(
            &FrontendMsg::Describe {
                kind: b'P',
                name: String::new(),
            }
            .encode(),
        );
        wire.extend_from_slice(
            &FrontendMsg::Execute {
                portal: String::new(),
                max_rows: 0,
            }
            .encode(),
        );
        wire.extend_from_slice(&FrontendMsg::Sync.encode());
        if let Err(e) = self.stream.write_all(&wire) {
            self.broken = true;
            return Err(map_io_timeout(e));
        }
        self.read_until_ready(false)
    }

    /// Closes a named prepared statement (`b'S'`) or portal (`b'P'`).
    pub fn close_handle(&mut self, kind: u8, name: &str) -> Result<(), PgError> {
        let mut wire = FrontendMsg::Close {
            kind,
            name: name.to_owned(),
        }
        .encode();
        wire.extend_from_slice(&FrontendMsg::Sync.encode());
        if let Err(e) = self.stream.write_all(&wire) {
            self.broken = true;
            return Err(map_io_timeout(e));
        }
        self.read_until_ready(false).map(|_| ())
    }

    /// Opens a streaming Extended Query portal cursor fetching at most `batch_size` rows per round-trip.
    pub fn query_stream<'a>(
        &'a mut self,
        query: &str,
        params: &[PgParam],
        batch_size: u32,
        cancel: CancelToken,
    ) -> Result<PgCursor<'a, S>, PgError> {
        let portal = "slime_cur".to_owned();
        let oids: Vec<u32> = params.iter().map(PgParam::oid).collect();
        let encoded: Vec<Option<Vec<u8>>> = params.iter().map(PgParam::encode_text).collect();
        let mut wire = FrontendMsg::Parse {
            statement: String::new(),
            query: query.to_owned(),
            param_oids: oids,
        }
        .encode();
        wire.extend_from_slice(
            &FrontendMsg::Bind {
                portal: portal.clone(),
                statement: String::new(),
                params: encoded,
                result_formats: vec![0],
            }
            .encode(),
        );
        wire.extend_from_slice(
            &FrontendMsg::Describe {
                kind: b'P',
                name: portal.clone(),
            }
            .encode(),
        );
        wire.extend_from_slice(&FrontendMsg::Flush.encode());
        if let Err(e) = self.stream.write_all(&wire) {
            self.broken = true;
            return Err(map_io_timeout(e));
        }
        let fields = loop {
            let msg = match BackendMsg::read_from(&mut self.stream) {
                Ok(m) => m,
                Err(e) => {
                    self.broken = true;
                    return Err(e);
                }
            };
            match msg {
                BackendMsg::ParseComplete | BackendMsg::BindComplete => {}
                BackendMsg::NoData => {
                    return Ok(PgCursor {
                        client: self,
                        portal,
                        fields: Vec::new(),
                        columns: Vec::new(),
                        batch_size: batch_size.max(1),
                        buf: std::collections::VecDeque::new(),
                        done: true,
                        closed: false,
                        cancel,
                    });
                }
                BackendMsg::NoticeResponse(_) => {}
                BackendMsg::ParameterStatus { name, value } => {
                    self.server_params.insert(name, value);
                }
                BackendMsg::RowDescription(f) => {
                    break f;
                }
                BackendMsg::ErrorResponse(e) => {
                    let _ = self.stream.write_all(&FrontendMsg::Sync.encode());
                    let _ = self.read_until_ready(false);
                    return Err(PgError::Server(e));
                }
                other => {
                    self.broken = true;
                    return Err(PgError::Protocol(format!("unexpected stream open msg: {other:?}")));
                }
            }
        };
        let columns = fields.iter().map(|f| f.name.clone()).collect();
        Ok(PgCursor {
            client: self,
            portal,
            fields,
            columns,
            batch_size: batch_size.max(1),
            buf: std::collections::VecDeque::new(),
            done: false,
            closed: false,
            cancel,
        })
    }

    /// Bulk-loads rows using PostgreSQL's native `COPY table (cols) FROM STDIN` text protocol.
    pub fn copy_in_tsv(
        &mut self,
        table: &str,
        columns: &[&str],
        rows: &[Vec<DbValue>],
    ) -> Result<u64, PgError> {
        let sql = format!("COPY {table} ({}) FROM STDIN", columns.join(", "));
        let mut wire = FrontendMsg::Parse {
            statement: String::new(),
            query: sql,
            param_oids: Vec::new(),
        }
        .encode();
        wire.extend_from_slice(
            &FrontendMsg::Bind {
                portal: String::new(),
                statement: String::new(),
                params: Vec::new(),
                result_formats: Vec::new(),
            }
            .encode(),
        );
        wire.extend_from_slice(
            &FrontendMsg::Execute {
                portal: String::new(),
                max_rows: 0,
            }
            .encode(),
        );
        wire.extend_from_slice(&FrontendMsg::Flush.encode());
        if let Err(e) = self.stream.write_all(&wire) {
            self.broken = true;
            return Err(map_io_timeout(e));
        }
        loop {
            match BackendMsg::read_from(&mut self.stream) {
                Ok(BackendMsg::ParseComplete | BackendMsg::BindComplete | BackendMsg::NoticeResponse(_)) => {}
                Ok(BackendMsg::CopyInResponse) => break,
                Ok(BackendMsg::ErrorResponse(e)) => {
                    let _ = self.stream.write_all(&FrontendMsg::Sync.encode());
                    let _ = self.read_until_ready(false);
                    return Err(PgError::Server(e));
                }
                Ok(other) => {
                    self.broken = true;
                    return Err(PgError::Protocol(format!("expected CopyInResponse, got {other:?}")));
                }
                Err(e) => {
                    self.broken = true;
                    return Err(e);
                }
            }
        }
        let mut payload = String::new();
        for row in rows {
            for (ci, v) in row.iter().enumerate() {
                if ci > 0 {
                    payload.push('\t');
                }
                match v {
                    DbValue::Null => payload.push_str("\\N"),
                    DbValue::Bool(b) => payload.push(if *b { 't' } else { 'f' }),
                    DbValue::I64(i) => payload.push_str(&i.to_string()),
                    DbValue::F64(f) => payload.push_str(&format!("{f:?}")),
                    DbValue::Text(s) => {
                        for ch in s.chars() {
                            match ch {
                                '\\' => payload.push_str("\\\\"),
                                '\t' => payload.push_str("\\t"),
                                '\n' => payload.push_str("\\n"),
                                '\r' => payload.push_str("\\r"),
                                c => payload.push(c),
                            }
                        }
                    }
                    DbValue::Bytes(b) => {
                        payload.push_str("\\\\x");
                        for byte in b {
                            payload.push_str(&format!("{byte:02x}"));
                        }
                    }
                }
            }
            payload.push('\n');
        }
        let mut finish = FrontendMsg::CopyData(payload.into_bytes()).encode();
        finish.extend_from_slice(&FrontendMsg::CopyDone.encode());
        finish.extend_from_slice(&FrontendMsg::Sync.encode());
        if let Err(e) = self.stream.write_all(&finish) {
            self.broken = true;
            return Err(map_io_timeout(e));
        }
        let res = self.read_until_ready(false)?;
        Ok(parse_pg_command_rows(&res.command_tag))
    }

    /// Sets PostgreSQL server-side `statement_timeout` in milliseconds (`0` disables).
    pub fn set_statement_timeout_ms(&mut self, timeout_ms: u64) -> Result<(), PgError> {
        let sql = format!("SET statement_timeout = {timeout_ms}");
        self.execute_params(&sql, &[]).map(|_| ())
    }

    /// Begins a transaction with default isolation.
    pub fn begin(&mut self) -> Result<(), PgError> {
        self.execute_params("BEGIN", &[]).map(|_| ())
    }

    /// Begins a transaction with explicit SQL isolation level.
    pub fn begin_isolation(&mut self, level: PgIsolation) -> Result<(), PgError> {
        let sql = match level {
            PgIsolation::ReadCommitted => "BEGIN ISOLATION LEVEL READ COMMITTED",
            PgIsolation::RepeatableRead => "BEGIN ISOLATION LEVEL REPEATABLE READ",
            PgIsolation::Serializable => "BEGIN ISOLATION LEVEL SERIALIZABLE",
        };
        self.execute_params(sql, &[]).map(|_| ())
    }

    /// Commits the current transaction.
    pub fn commit(&mut self) -> Result<(), PgError> {
        self.execute_params("COMMIT", &[]).map(|_| ())
    }

    /// Rolls back the current transaction.
    pub fn rollback(&mut self) -> Result<(), PgError> {
        self.execute_params("ROLLBACK", &[]).map(|_| ())
    }

    /// Begins a scoped transaction that automatically rolls back on drop if uncommitted.
    pub fn begin_tx(&mut self) -> Result<PgTx<'_, S>, PgError> {
        self.begin()?;
        Ok(PgTx {
            client: self,
            finished: false,
        })
    }

    /// Inspects a table's columns from `information_schema.columns` into a [`StructSchema`].
    pub fn inspect_table_schema(&mut self, table: &str) -> Result<StructSchema, PgError> {
        let rows = self.query_typed(
            "SELECT column_name, data_type, is_nullable FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 ORDER BY ordinal_position",
            &[PgParam::Text(table.to_owned())],
            0,
        )?;
        if rows.is_empty() {
            return Err(PgError::SchemaDrift(format!(
                "table `{table}` not found in public catalog"
            )));
        }
        let mut fields = Vec::with_capacity(rows.len());
        for row in rows {
            if row.len() != 3 {
                return Err(PgError::Protocol("catalog query returned unexpected arity".into()));
            }
            let PgValue::Text(name) = &row[0] else {
                return Err(PgError::Protocol("catalog column_name not text".into()));
            };
            let PgValue::Text(data_type) = &row[1] else {
                return Err(PgError::Protocol("catalog data_type not text".into()));
            };
            let PgValue::Text(is_nullable) = &row[2] else {
                return Err(PgError::Protocol("catalog is_nullable not text".into()));
            };
            let ty = map_pg_catalog_type(data_type)?;
            fields.push(SchemaField {
                name: name.clone(),
                ty,
                nullable: is_nullable.eq_ignore_ascii_case("YES"),
                default_val: None,
            });
        }
        Ok(StructSchema {
            name: table.to_owned(),
            fields,
        })
    }

    /// Compares the live catalog schema for `expected.name` against `expected` using [`plan_migration`].
    pub fn check_schema_drift(&mut self, expected: &StructSchema) -> Result<SchemaPlan, PgError> {
        let live = self.inspect_table_schema(&expected.name)?;
        plan_migration(&live, expected).map_err(|e| PgError::SchemaDrift(e.to_string()))
    }

    /// Sends `Terminate` cleanly.
    pub fn close(mut self) {
        let _ = self.stream.write_all(&FrontendMsg::Terminate.encode());
    }
}

/// Scoped transaction handle that rolls back automatically on drop unless committed.
pub struct PgTx<'a, S: Read + Write> {
    client: &'a mut PgClient<S>,
    finished: bool,
}

impl<S: Read + Write> PgTx<'_, S> {
    /// Executes a parameterized query within this transaction.
    pub fn execute_params(
        &mut self,
        query: &str,
        params: &[PgParam],
    ) -> Result<PgQueryResult, PgError> {
        self.client.execute_params(query, params)
    }

    /// Commits this transaction explicitly.
    pub fn commit(mut self) -> Result<(), PgError> {
        self.finished = true;
        self.client.commit()
    }

    /// Rolls back this transaction explicitly.
    pub fn rollback(mut self) -> Result<(), PgError> {
        self.finished = true;
        self.client.rollback()
    }
}

impl<S: Read + Write> Drop for PgTx<'_, S> {
    fn drop(&mut self) {
        if !self.finished && !self.client.is_broken() && self.client.ready_state() != b'I' {
            let _ = self.client.rollback();
        }
    }
}

fn map_pg_catalog_type(raw: &str) -> Result<FieldType, PgError> {
    match raw.to_ascii_lowercase().as_str() {
        "boolean" => Ok(FieldType::Bool),
        "smallint" | "integer" | "bigint" => Ok(FieldType::I64),
        "real" | "double precision" | "numeric" => Ok(FieldType::F64),
        "text" | "character varying" | "character" => Ok(FieldType::Text),
        "bytea" => Ok(FieldType::Bytes),
        other => Err(PgError::SchemaDrift(format!(
            "unsupported PostgreSQL catalog type `{other}`"
        ))),
    }
}

fn map_io_timeout(e: std::io::Error) -> PgError {
    if matches!(
        e.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        PgError::Timeout(e.to_string())
    } else {
        PgError::Io(e.to_string())
    }
}

struct PoolInner {
    idle: Vec<PgClient<Box<dyn PgReadWrite>>>,
    total_live: usize,
}

/// Bounded PostgreSQL connection pool with health checks, dirty-tx rollback, and dead-conn eviction.
pub struct PgPool {
    cfg: PgConnectConfig,
    max_size: usize,
    state: Arc<(Mutex<PoolInner>, Condvar)>,
}

impl PgPool {
    /// Creates a bounded connection pool capped at `max_size` live connections.
    pub fn new(cfg: PgConnectConfig, max_size: usize) -> Result<Self, PgError> {
        if max_size == 0 {
            return Err(PgError::Protocol("PgPool max_size must be >= 1".into()));
        }
        Ok(Self {
            cfg,
            max_size,
            state: Arc::new((
                Mutex::new(PoolInner {
                    idle: Vec::new(),
                    total_live: 0,
                }),
                Condvar::new(),
            )),
        })
    }

    /// Acquires a healthy connection before `timeout`, rolling back/replacing stale ones.
    pub fn acquire(
        &self,
        timeout: Duration,
        tls: Option<&dyn PgTlsConnector>,
    ) -> Result<PgPooledConn<'_>, PgError> {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let (maybe_conn, should_create) = {
                let (mu, cv) = &*self.state;
                let mut guard = mu
                    .lock()
                    .map_err(|_| PgError::Protocol("pool mutex poisoned".into()))?;
                if let Some(c) = guard.idle.pop() {
                    (Some(c), false)
                } else if guard.total_live < self.max_size {
                    guard.total_live += 1;
                    (None, true)
                } else if let Some(dl) = deadline {
                    let now = Instant::now();
                    if now >= dl {
                        return Err(PgError::Timeout("connection pool checkout timed out".into()));
                    }
                    let _ = cv.wait_timeout(guard, dl - now);
                    continue;
                } else {
                    drop(cv.wait(guard));
                    continue;
                }
            };
            if let Some(mut conn) = maybe_conn {
                if !conn.is_broken() && conn.execute_params("SELECT 1", &[]).is_ok() {
                    return Ok(PgPooledConn {
                        pool: self,
                        conn: Some(conn),
                    });
                }
                // Evict dead connection and decrement live count before retrying.
                conn.close();
                self.decrement_live();
                continue;
            }
            if should_create {
                match PgClient::connect_with_retry(&self.cfg, tls) {
                    Ok(conn) => {
                        return Ok(PgPooledConn {
                            pool: self,
                            conn: Some(conn),
                        });
                    }
                    Err(e) => {
                        self.decrement_live();
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Returns `(idle_count, total_live_count)` for observability and leak checks.
    pub fn counts(&self) -> (usize, usize) {
        let (mu, _) = &*self.state;
        let guard = mu.lock().unwrap_or_else(|p| p.into_inner());
        (guard.idle.len(), guard.total_live)
    }

    fn decrement_live(&self) {
        let (mu, cv) = &*self.state;
        let mut guard = mu.lock().unwrap_or_else(|p| p.into_inner());
        guard.total_live = guard.total_live.saturating_sub(1);
        cv.notify_one();
    }

    fn return_conn(&self, mut conn: PgClient<Box<dyn PgReadWrite>>) {
        if !conn.is_broken() && conn.ready_state() != b'I' && conn.rollback().is_err() {
            conn.broken = true;
        }
        if conn.is_broken() || conn.ready_state() != b'I' {
            conn.close();
            self.decrement_live();
            return;
        }
        let (mu, cv) = &*self.state;
        let mut guard = mu.lock().unwrap_or_else(|p| p.into_inner());
        guard.idle.push(conn);
        cv.notify_one();
    }
}

impl Drop for PgPool {
    fn drop(&mut self) {
        let (mu, _) = &*self.state;
        let idle = {
            let mut guard = mu.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut guard.idle)
        };
        for conn in idle {
            conn.close();
        }
    }
}

/// Pooled PostgreSQL connection guard returned by [`PgPool::acquire`].
pub struct PgPooledConn<'a> {
    pool: &'a PgPool,
    conn: Option<PgClient<Box<dyn PgReadWrite>>>,
}

impl std::ops::Deref for PgPooledConn<'_> {
    type Target = PgClient<Box<dyn PgReadWrite>>;
    fn deref(&self) -> &Self::Target {
        self.conn.as_ref().expect("live pooled connection")
    }
}

impl std::ops::DerefMut for PgPooledConn<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.conn.as_mut().expect("live pooled connection")
    }
}

impl Drop for PgPooledConn<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.pool.return_conn(conn);
        }
    }
}

/// RFC 7677 `SCRAM-SHA-256` client state machine.
pub struct ScramClient {
    password: String,
    client_nonce: String,
    client_first_bare: String,
    server_sig: [u8; 32],
}

impl ScramClient {
    /// Creates a new `SCRAM-SHA-256` client handshake.
    pub fn new(user: &str, password: &str, client_nonce: &str) -> Self {
        let escaped_user = user.replace('=', "=3D").replace(',', "=2C");
        let bare = format!("n={escaped_user},r={client_nonce}");
        Self {
            password: password.to_owned(),
            client_nonce: client_nonce.to_owned(),
            client_first_bare: bare,
            server_sig: [0u8; 32],
        }
    }

    /// Generates `client-first-message` (`n,,n=<user>,r=<nonce>`).
    pub fn client_first_message(&self) -> String {
        format!("n,,{}", self.client_first_bare)
    }

    /// Consumes `server-first-message`, computes the PBKDF2-HMAC-SHA-256 proof, and returns
    /// `client-final-message`.
    pub fn handle_server_first(&mut self, server_first: &str) -> Result<String, PgError> {
        let mut nonce = None;
        let mut salt_b64 = None;
        let mut iters = None;
        for part in server_first.split(',') {
            if let Some(v) = part.strip_prefix("r=") {
                nonce = Some(v);
            } else if let Some(v) = part.strip_prefix("s=") {
                salt_b64 = Some(v);
            } else if let Some(v) = part.strip_prefix("i=") {
                iters = v.parse::<u32>().ok().filter(|&n| (1..=1_000_000).contains(&n));
            }
        }
        let nonce = nonce.ok_or_else(|| PgError::Auth("SCRAM missing nonce".into()))?;
        if !nonce.starts_with(&self.client_nonce) || nonce.len() <= self.client_nonce.len() {
            return Err(PgError::Auth("SCRAM server nonce mismatch".into()));
        }
        let salt = b64_decode(salt_b64.ok_or_else(|| PgError::Auth("SCRAM missing salt".into()))?)
            .map_err(PgError::Auth)?;
        let iters = iters.ok_or_else(|| PgError::Auth("SCRAM missing/invalid iteration count".into()))?;

        let salted = pbkdf2_hmac_sha256(self.password.as_bytes(), &salt, iters);
        let client_key = hmac_sha256(&salted, b"Client Key");
        let stored_key = sha256(&client_key);
        let server_key = hmac_sha256(&salted, b"Server Key");

        let final_no_proof = format!("c=biws,r={nonce}");
        let auth_msg = format!("{},{server_first},{final_no_proof}", self.client_first_bare);
        let client_sig = hmac_sha256(&stored_key, auth_msg.as_bytes());
        self.server_sig = hmac_sha256(&server_key, auth_msg.as_bytes());

        let mut proof = [0u8; 32];
        for i in 0..32 {
            proof[i] = client_key[i] ^ client_sig[i];
        }
        Ok(format!("{final_no_proof},p={}", b64_encode(&proof)))
    }

    /// Validates the server's `v=<base64>` verifier from `server-final-message`.
    pub fn verify_server_final(&self, server_final: &str) -> Result<(), PgError> {
        let v_b64 = server_final
            .strip_prefix("v=")
            .ok_or_else(|| PgError::Auth(format!("SCRAM server error: {server_final}")))?;
        let got = b64_decode(v_b64).map_err(PgError::Auth)?;
        if !ct_eq(got.as_slice(), &self.server_sig) {
            return Err(PgError::Auth("SCRAM server signature mismatch".into()));
        }
        Ok(())
    }
}

/// Companion `SCRAM-SHA-256` server state machine for local testing & mock PGv3 servers.
pub struct ScramServer {
    stored_key: [u8; 32],
    server_key: [u8; 32],
    salt: Vec<u8>,
    iters: u32,
    server_nonce: String,
    client_nonce: String,
    client_first_bare: String,
    server_first: String,
}

impl ScramServer {
    /// Initializes a SCRAM-SHA-256 verifier for `password`.
    pub fn new(password: &str, salt: Vec<u8>, iters: u32, server_nonce: &str) -> Self {
        let salted = pbkdf2_hmac_sha256(password.as_bytes(), &salt, iters);
        let client_key = hmac_sha256(&salted, b"Client Key");
        Self {
            stored_key: sha256(&client_key),
            server_key: hmac_sha256(&salted, b"Server Key"),
            salt,
            iters,
            server_nonce: server_nonce.to_owned(),
            client_nonce: String::new(),
            client_first_bare: String::new(),
            server_first: String::new(),
        }
    }

    /// Handles `client-first-message` and returns `server-first-message`.
    pub fn handle_client_first(&mut self, msg: &str) -> Result<String, PgError> {
        let bare = msg
            .strip_prefix("n,,")
            .ok_or_else(|| PgError::Auth("SCRAM expected GS2 header n,,".into()))?;
        let client_nonce = bare
            .split(',')
            .find_map(|p| p.strip_prefix("r="))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PgError::Auth("SCRAM client missing nonce".into()))?;
        self.client_nonce = client_nonce.to_owned();
        self.client_first_bare = bare.to_owned();
        self.server_first = format!(
            "r={client_nonce}{},s={},i={}",
            self.server_nonce,
            b64_encode(&self.salt),
            self.iters
        );
        Ok(self.server_first.clone())
    }

    /// Verifies `client-final-message` and returns `server-final-message` (`v=...`).
    pub fn handle_client_final(&self, msg: &str) -> Result<String, PgError> {
        let (no_proof, p_b64) = msg
            .split_once(",p=")
            .ok_or_else(|| PgError::Auth("SCRAM client-final missing proof".into()))?;
        let expected_no_proof = format!("c=biws,r={}{}", self.client_nonce, self.server_nonce);
        if no_proof != expected_no_proof {
            return Err(PgError::Auth("SCRAM client-final channel/nonce mismatch".into()));
        }
        let proof = b64_decode(p_b64).map_err(PgError::Auth)?;
        if proof.len() != 32 {
            return Err(PgError::Auth("SCRAM proof wrong length".into()));
        }
        let auth_msg = format!("{},{},{no_proof}", self.client_first_bare, self.server_first);
        let client_sig = hmac_sha256(&self.stored_key, auth_msg.as_bytes());
        let mut recovered_ck = [0u8; 32];
        for i in 0..32 {
            recovered_ck[i] = proof[i] ^ client_sig[i];
        }
        if !ct_eq(&sha256(&recovered_ck), &self.stored_key) {
            return Err(PgError::Auth("SCRAM invalid client password proof".into()));
        }
        let server_sig = hmac_sha256(&self.server_key, auth_msg.as_bytes());
        Ok(format!("v={}", b64_encode(&server_sig)))
    }
}

fn push_cstr(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn push_tagged(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes());
    out.extend_from_slice(body);
}

fn read_u32(buf: &[u8], off: usize) -> Result<u32, PgError> {
    let slice = buf
        .get(off..off + 4)
        .ok_or_else(|| PgError::Protocol("short PG u32".into()))?;
    Ok(u32::from_be_bytes(slice.try_into().expect("4B")))
}

fn read_u16(buf: &[u8], off: usize) -> Result<u16, PgError> {
    let slice = buf
        .get(off..off + 2)
        .ok_or_else(|| PgError::Protocol("short PG u16".into()))?;
    Ok(u16::from_be_bytes(slice.try_into().expect("2B")))
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn read_error_or_notice_msg(body: &[u8]) -> Result<String, PgError> {
    let mut cur = body;
    let mut msg = String::new();
    while let Some(&ftype) = cur.first() {
        if ftype == 0 {
            break;
        }
        let (val, rest) = read_cstr(&cur[1..])?;
        if ftype == b'M' {
            msg = val;
        }
        cur = rest;
    }
    Ok(msg)
}

fn read_cstr(buf: &[u8]) -> Result<(String, &[u8]), PgError> {
    let pos = buf
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| PgError::Protocol("unterminated PG C-string".into()))?;
    let s = std::str::from_utf8(&buf[..pos])
        .map_err(|_| PgError::Protocol("non-UTF-8 PG C-string".into()))?
        .to_owned();
    Ok((s, &buf[pos + 1..]))
}

// --- Pure safe-Rust SHA-256, HMAC-SHA-256, PBKDF2-HMAC-SHA-256, and Base64 ---

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
    0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
    0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
    0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
    0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
    0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
    0xc671_78f2,
];

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a,
        0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let b = i * 4;
            *slot = u32::from_be_bytes(chunk[b..b + 4].try_into().expect("4B"));
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1); d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (s, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut out = [0u8; 32];
    for (i, w) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }
    out
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    let mut outer = [0u8; 96];
    for i in 0..64 {
        inner.push(k[i] ^ 0x36);
        outer[i] = k[i] ^ 0x5c;
    }
    inner.extend_from_slice(msg);
    let ih = sha256(&inner);
    outer[64..].copy_from_slice(&ih);
    sha256(&outer)
}

fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut first_in = Vec::with_capacity(salt.len() + 4);
    first_in.extend_from_slice(salt);
    first_in.extend_from_slice(&1u32.to_be_bytes());
    let mut u = hmac_sha256(password, &first_in);
    let mut out = u;
    for _ in 1..iterations {
        u = hmac_sha256(password, &u);
        for (o, &b) in out.iter_mut().zip(&u) {
            *o ^= b;
        }
    }
    out
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64[((n >> 18) & 63) as usize] as char);
        out.push(B64[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { B64[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn generate_client_nonce() -> Result<String, PgError> {
    let mut raw = [0u8; 18];
    #[cfg(unix)]
    {
        let mut f = std::fs::File::open("/dev/urandom")
            .map_err(|e| PgError::Io(format!("failed to open /dev/urandom: {e}")))?;
        f.read_exact(&mut raw)
            .map_err(|e| PgError::Io(format!("failed to read /dev/urandom: {e}")))?;
    }
    #[cfg(not(unix))]
    {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1)
            ^ u128::from(std::process::id());
        raw[..16].copy_from_slice(&seed.to_le_bytes());
    }
    Ok(b64_encode(&raw))
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    let val = |c: u8| -> Result<u8, String> {
        match c {
            b'A'..=b'Z' => Ok(c - b'A'),
            b'a'..=b'z' => Ok(c - b'a' + 26),
            b'0'..=b'9' => Ok(c - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 byte `0x{c:02x}`")),
        }
    };
    let bytes = s.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err("base64 length must be a multiple of 4".into());
    }
    let chunks: Vec<&[u8]> = bytes.chunks_exact(4).collect();
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = idx + 1 == chunks.len();
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err("invalid base64 padding".into());
            }
        } else {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] == b'=' {
                if !is_last {
                    return Err("invalid base64 padding".into());
                }
            } else {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

fn parse_pg_command_rows(tag: &str) -> u64 {
    tag.split_whitespace()
        .last()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0)
}

/// Streaming PostgreSQL Extended Query portal cursor honoring [`CancelToken`].
pub struct PgCursor<'a, S: Read + Write> {
    client: &'a mut PgClient<S>,
    portal: String,
    fields: Vec<PgFieldDesc>,
    columns: Vec<String>,
    batch_size: u32,
    buf: std::collections::VecDeque<DbRow>,
    done: bool,
    closed: bool,
    cancel: CancelToken,
}

impl<S: Read + Write> PgCursor<'_, S> {
    fn fetch_batch(&mut self) -> Result<(), PgError> {
        let mut wire = FrontendMsg::Execute {
            portal: self.portal.clone(),
            max_rows: self.batch_size,
        }
        .encode();
        wire.extend_from_slice(&FrontendMsg::Flush.encode());
        if let Err(e) = self.client.stream.write_all(&wire) {
            self.client.broken = true;
            return Err(map_io_timeout(e));
        }
        loop {
            let msg = match BackendMsg::read_from(&mut self.client.stream) {
                Ok(m) => m,
                Err(e) => {
                    self.client.broken = true;
                    return Err(e);
                }
            };
            match msg {
                BackendMsg::DataRow(cells) => {
                    if cells.len() != self.fields.len() {
                        self.client.broken = true;
                        return Err(PgError::Protocol("DataRow column count mismatch".into()));
                    }
                    let mut vals = Vec::with_capacity(cells.len());
                    for (desc, cell) in self.fields.iter().zip(cells.iter()) {
                        vals.push(pg_val_to_db(PgValue::decode(desc, cell.as_deref())?));
                    }
                    self.buf.push_back(DbRow {
                        columns: self.columns.clone(),
                        values: vals,
                    });
                }
                BackendMsg::PortalSuspended => break,
                BackendMsg::CommandComplete(_) => {
                    self.done = true;
                    break;
                }
                BackendMsg::NoticeResponse(_) => {}
                BackendMsg::ParameterStatus { name, value } => {
                    self.client.server_params.insert(name, value);
                }
                BackendMsg::ErrorResponse(e) => {
                    self.done = true;
                    return Err(PgError::Server(e));
                }
                other => {
                    self.client.broken = true;
                    return Err(PgError::Protocol(format!("unexpected stream msg: {other:?}")));
                }
            }
        }
        Ok(())
    }
}

impl<S: Read + Write> DbCursor for PgCursor<'_, S> {
    fn columns(&self) -> &[String] {
        &self.columns
    }

    fn next_row(&mut self) -> Result<Option<DbRow>, DbErr> {
        if self.closed {
            return Err(DbErr::new(DbErrorCode::FinalizedHandle, "PG cursor closed"));
        }
        if self.cancel.is_cancelled() {
            self.close();
            return Err(DbErr::new(DbErrorCode::Cancelled, "PG stream cancelled"));
        }
        if let Some(row) = self.buf.pop_front() {
            return Ok(Some(row));
        }
        if self.done {
            self.close();
            return Ok(None);
        }
        self.fetch_batch().map_err(DbErr::from)?;
        if self.cancel.is_cancelled() {
            self.close();
            return Err(DbErr::new(DbErrorCode::Cancelled, "PG stream cancelled"));
        }
        Ok(self.buf.pop_front())
    }

    fn cancel(&mut self) {
        self.cancel.cancel();
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if !self.client.is_broken() {
            let mut wire = FrontendMsg::Close {
                kind: b'P',
                name: self.portal.clone(),
            }
            .encode();
            wire.extend_from_slice(&FrontendMsg::Sync.encode());
            if self.client.stream.write_all(&wire).is_ok() {
                let _ = self.client.read_until_ready(false);
            } else {
                self.client.broken = true;
            }
        }
    }
}

impl<S: Read + Write> Drop for PgCursor<'_, S> {
    fn drop(&mut self) {
        self.close();
    }
}

fn db_val_to_pg(v: &DbValue) -> PgParam {
    match v {
        DbValue::Null => PgParam::Null(None),
        DbValue::Bool(b) => PgParam::Bool(*b),
        DbValue::I64(i) => PgParam::I64(*i),
        DbValue::F64(f) => PgParam::F64(*f),
        DbValue::Text(s) => PgParam::Text(s.clone()),
        DbValue::Bytes(b) => PgParam::Bytea(b.clone()),
    }
}

fn pg_val_to_db(v: PgValue) -> DbValue {
    match v {
        PgValue::Null => DbValue::Null,
        PgValue::Bool(b) => DbValue::Bool(b),
        PgValue::I16(i) => DbValue::I64(i64::from(i)),
        PgValue::I32(i) => DbValue::I64(i64::from(i)),
        PgValue::I64(i) => DbValue::I64(i),
        PgValue::F32(f) => DbValue::F64(f64::from(f)),
        PgValue::F64(f) => DbValue::F64(f),
        PgValue::Text(s) => DbValue::Text(s),
        PgValue::Bytea(b) => DbValue::Bytes(b),
    }
}

/// [`DbProvider`] adapter backed by [`PgClient`].
pub struct PgProvider<S: Read + Write = TcpStream> {
    client: PgClient<S>,
}

impl<S: Read + Write> PgProvider<S> {
    /// Wraps a connected [`PgClient`].
    pub fn new(client: PgClient<S>) -> Self {
        Self { client }
    }

    /// Mutable access to the underlying [`PgClient`].
    pub fn client_mut(&mut self) -> &mut PgClient<S> {
        &mut self.client
    }
}

impl<S: Read + Write> DbProvider for PgProvider<S> {
    fn dialect(&self) -> DbDialect {
        DbDialect::Postgres
    }

    fn exec(&mut self, sql: &str, params: &[DbValue]) -> Result<u64, DbErr> {
        let pp: Vec<PgParam> = params.iter().map(db_val_to_pg).collect();
        let res = self.client.execute_params(sql, &pp).map_err(DbErr::from)?;
        Ok(parse_pg_command_rows(&res.command_tag))
    }

    fn query(&mut self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, DbErr> {
        let pp: Vec<PgParam> = params.iter().map(db_val_to_pg).collect();
        let oids: Vec<u32> = pp.iter().map(PgParam::oid).collect();
        let enc: Vec<Option<Vec<u8>>> = pp.iter().map(PgParam::encode_text).collect();
        let res = self
            .client
            .execute_extended_inner(sql, &oids, &enc, 0)
            .map_err(DbErr::from)?;
        let cols: Vec<String> = res.fields.iter().map(|f| f.name.clone()).collect();
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            if row.len() != res.fields.len() {
                return Err(DbErr::new(DbErrorCode::InvalidSql, "DataRow arity mismatch"));
            }
            let mut values = Vec::with_capacity(row.len());
            for (d, c) in res.fields.iter().zip(row.iter()) {
                values.push(pg_val_to_db(PgValue::decode(d, c.as_deref()).map_err(DbErr::from)?));
            }
            out.push(DbRow {
                columns: cols.clone(),
                values,
            });
        }
        Ok(out)
    }

    fn query_stream<'a>(
        &'a mut self,
        sql: &str,
        params: &[DbValue],
        batch_size: u32,
        cancel: CancelToken,
    ) -> Result<Box<dyn DbCursor + 'a>, DbErr> {
        let pp: Vec<PgParam> = params.iter().map(db_val_to_pg).collect();
        let cur = self
            .client
            .query_stream(sql, &pp, batch_size, cancel)
            .map_err(DbErr::from)?;
        Ok(Box::new(cur))
    }

    fn bulk_load(
        &mut self,
        table: &str,
        columns: &[&str],
        rows: &[Vec<DbValue>],
    ) -> Result<u64, DbErr> {
        self.client.copy_in_tsv(table, columns, rows).map_err(DbErr::from)
    }

    fn begin(&mut self) -> Result<(), DbErr> {
        self.client.begin().map_err(DbErr::from)
    }

    fn commit(&mut self) -> Result<(), DbErr> {
        self.client.commit().map_err(DbErr::from)
    }

    fn rollback(&mut self) -> Result<(), DbErr> {
        self.client.rollback().map_err(DbErr::from)
    }

    fn schema_version(&mut self) -> Result<u32, DbErr> {
        self.exec(
            "CREATE TABLE IF NOT EXISTS _slime_schema_version (id INT PRIMARY KEY, version INT NOT NULL)",
            &[],
        )?;
        let rows = self.query("SELECT version FROM _slime_schema_version WHERE id = $1", &[DbValue::I64(1)])?;
        match rows.first().and_then(|r| r.values.first()) {
            Some(DbValue::I64(v)) => Ok((*v).max(0) as u32),
            _ => Ok(0),
        }
    }

    fn set_schema_version(&mut self, version: u32) -> Result<(), DbErr> {
        self.exec(
            "INSERT INTO _slime_schema_version (id, version) VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET version = $2",
            &[DbValue::I64(1), DbValue::I64(i64::from(version))],
        )?;
        Ok(())
    }

    fn inspect_table(&mut self, table: &str) -> Result<StructSchema, DbErr> {
        self.client.inspect_table_schema(table).map_err(DbErr::from)
    }
}
