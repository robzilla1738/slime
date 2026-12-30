//! Pure safe-Rust MySQL / MariaDB wire protocol v4.1+ client (`#![forbid(unsafe_code)]`,
//! zero external crates): `HandshakeV10`, `HandshakeResponse41`, `mysql_native_password`
//! (SHA-1) & `caching_sha2_password` fast-auth, `COM_QUERY` with row-by-row streaming cursor,
//! `COM_STMT_PREPARE`/`EXECUTE`/`CLOSE`, `KILL QUERY` cancellation, `BEGIN`/`COMMIT`/`ROLLBACK`
//! with `CommitUncertain` tracking, bulk multi-row INSERT batching, `information_schema`
//! schema drift checking, and bounded pooling.

use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::db_iface::{
    CancelToken, DbCursor, DbDialect, DbErr, DbErrorCode, DbProvider, DbRow, DbValue,
};
use crate::migrate::{FieldType, SchemaField, StructSchema};

const CLIENT_LONG_PASSWORD: u32 = 1;
const CLIENT_PROTOCOL_41: u32 = 1 << 9;
const CLIENT_SECURE_CONNECTION: u32 = 1 << 15;
const CLIENT_PLUGIN_AUTH: u32 = 1 << 19;
const CLIENT_CONNECT_WITH_DB: u32 = 1 << 3;
const CLIENT_DEPRECATE_EOF: u32 = 1 << 24;

const COM_QUIT: u8 = 0x01;
const COM_QUERY: u8 = 0x03;
const COM_PING: u8 = 0x0e;
const COM_STMT_PREPARE: u8 = 0x16;
const COM_STMT_EXECUTE: u8 = 0x17;
const COM_STMT_CLOSE: u8 = 0x19;

const MAX_PACKET_LEN: usize = 16 * 1024 * 1024 - 1;

/// MySQL / MariaDB wire protocol error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MysqlError {
    /// Socket or stream error prior to an ambiguous `COMMIT`.
    Io(String),
    /// Malformed wire packet.
    Protocol(String),
    /// Authentication error.
    Auth(String),
    /// Server ERR packet (`code`, `message`).
    Server {
        /// Numeric MySQL error code.
        code: u16,
        /// Human-readable server message.
        message: String,
    },
    /// Timeout waiting for response or pool slot.
    Timeout(String),
    /// Connection dropped after `COMMIT` bytes hit the wire.
    CommitUncertain(String),
    /// Caller cancelled an active row stream.
    Cancelled(String),
    /// Schema drift detected.
    SchemaDrift(String),
}

impl fmt::Display for MysqlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) => write!(f, "MySQL I/O error: {m}"),
            Self::Protocol(m) => write!(f, "MySQL protocol error: {m}"),
            Self::Auth(m) => write!(f, "MySQL auth error: {m}"),
            Self::Server { code, message } => write!(f, "MySQL error {code}: {message}"),
            Self::Timeout(m) => write!(f, "MySQL timeout: {m}"),
            Self::CommitUncertain(m) => write!(f, "MySQL commit uncertain: {m}"),
            Self::Cancelled(m) => write!(f, "MySQL cancelled: {m}"),
            Self::SchemaDrift(m) => write!(f, "MySQL schema drift: {m}"),
        }
    }
}

impl std::error::Error for MysqlError {}

impl From<MysqlError> for DbErr {
    fn from(e: MysqlError) -> Self {
        match e {
            MysqlError::Io(m) => DbErr::new(DbErrorCode::Io, m),
            MysqlError::Protocol(m) => DbErr::new(DbErrorCode::InvalidSql, m),
            MysqlError::Auth(m) => DbErr::new(DbErrorCode::PermissionDenied, m),
            MysqlError::Server { code, message } => {
                let mapped = match code {
                    1062 => DbErrorCode::UniqueConflict,
                    1048 => DbErrorCode::NullViolation,
                    1205 | 1213 => DbErrorCode::Locked,
                    1451 | 1452 => DbErrorCode::Constraint,
                    1317 => DbErrorCode::Cancelled,
                    _ => DbErrorCode::InvalidSql,
                };
                DbErr::new(mapped, message).with_provider_code(code.to_string())
            }
            MysqlError::Timeout(m) => DbErr::new(DbErrorCode::TimedOut, m),
            MysqlError::CommitUncertain(m) => DbErr::new(DbErrorCode::CommitUncertain, m),
            MysqlError::Cancelled(m) => DbErr::new(DbErrorCode::Cancelled, m),
            MysqlError::SchemaDrift(m) => DbErr::new(DbErrorCode::SchemaMismatch, m),
        }
    }
}

/// Column definition from a MySQL result set header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MysqlColumn {
    /// Column name or alias.
    pub name: String,
    /// Character set / collation number (`63` = `BINARY`).
    pub charsetnr: u16,
    /// MySQL wire column type code.
    pub col_type: u8,
    /// Column flags.
    pub flags: u16,
}

/// Writes one MySQL v4.1 packet `(3-byte LE len, 1-byte seq, payload)` in a single write.
pub fn write_packet<W: Write>(w: &mut W, seq: u8, payload: &[u8]) -> Result<(), MysqlError> {
    if payload.len() > MAX_PACKET_LEN {
        return Err(MysqlError::Protocol("MySQL packet exceeds 16 MiB".into()));
    }
    let len = payload.len();
    let mut frame = Vec::with_capacity(4 + len);
    frame.push((len & 0xff) as u8);
    frame.push(((len >> 8) & 0xff) as u8);
    frame.push(((len >> 16) & 0xff) as u8);
    frame.push(seq);
    frame.extend_from_slice(payload);
    w.write_all(&frame).map_err(map_mysql_io)?;
    w.flush().map_err(map_mysql_io)?;
    Ok(())
}

/// Reads one MySQL v4.1 packet returning `(seq, payload)`.
pub fn read_packet<R: Read>(r: &mut R) -> Result<(u8, Vec<u8>), MysqlError> {
    let mut hdr = [0u8; 4];
    r.read_exact(&mut hdr).map_err(map_mysql_io)?;
    let len = usize::from(hdr[0]) | (usize::from(hdr[1]) << 8) | (usize::from(hdr[2]) << 16);
    if len > MAX_PACKET_LEN {
        return Err(MysqlError::Protocol(format!("invalid MySQL packet len {len}")));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).map_err(map_mysql_io)?;
    Ok((hdr[3], body))
}

fn map_mysql_io(e: std::io::Error) -> MysqlError {
    if matches!(
        e.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        MysqlError::Timeout(e.to_string())
    } else {
        MysqlError::Io(e.to_string())
    }
}

fn parse_err_packet(body: &[u8]) -> MysqlError {
    if body.len() < 3 {
        return MysqlError::Protocol("truncated MySQL ERR packet".into());
    }
    let code = u16::from_le_bytes([body[1], body[2]]);
    let msg_off = if body.get(3) == Some(&b'#') && body.len() >= 9 {
        9
    } else {
        3
    };
    let message = String::from_utf8_lossy(&body[msg_off..]).into_owned();
    MysqlError::Server { code, message }
}

/// Parses length-encoded unsigned integer `(value, remaining)`.
pub fn read_lenenc_int(cur: &[u8]) -> Result<(u64, &[u8]), MysqlError> {
    let &first = cur
        .first()
        .ok_or_else(|| MysqlError::Protocol("truncated lenenc int".into()))?;
    let rest = &cur[1..];
    match first {
        0..=0xfa => Ok((u64::from(first), rest)),
        0xfc => {
            let b = rest
                .get(..2)
                .ok_or_else(|| MysqlError::Protocol("truncated lenenc u16".into()))?;
            Ok((u64::from(u16::from_le_bytes([b[0], b[1]])), &rest[2..]))
        }
        0xfd => {
            let b = rest
                .get(..3)
                .ok_or_else(|| MysqlError::Protocol("truncated lenenc u24".into()))?;
            let v = u64::from(b[0]) | (u64::from(b[1]) << 8) | (u64::from(b[2]) << 16);
            Ok((v, &rest[3..]))
        }
        0xfe => {
            let b = rest
                .get(..8)
                .ok_or_else(|| MysqlError::Protocol("truncated lenenc u64".into()))?;
            let arr: [u8; 8] = b
                .try_into()
                .map_err(|_| MysqlError::Protocol("bad lenenc u64".into()))?;
            Ok((u64::from_le_bytes(arr), &rest[8..]))
        }
        other => Err(MysqlError::Protocol(format!("invalid lenenc prefix 0x{other:02x}"))),
    }
}

fn read_lenenc_bytes(cur: &[u8]) -> Result<(Option<Vec<u8>>, &[u8]), MysqlError> {
    if cur.first() == Some(&0xfb) {
        return Ok((None, &cur[1..]));
    }
    let (len, rest) = read_lenenc_int(cur)?;
    let n = usize::try_from(len).map_err(|_| MysqlError::Protocol("lenenc overflow".into()))?;
    let data = rest
        .get(..n)
        .ok_or_else(|| MysqlError::Protocol("truncated lenenc bytes".into()))?;
    Ok((Some(data.to_vec()), &rest[n..]))
}

fn read_cstr(cur: &[u8]) -> Result<(String, &[u8]), MysqlError> {
    let pos = cur
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| MysqlError::Protocol("unterminated MySQL C-string".into()))?;
    let s = String::from_utf8_lossy(&cur[..pos]).into_owned();
    Ok((s, &cur[pos + 1..]))
}

fn write_lenenc_int(out: &mut Vec<u8>, v: u64) {
    if v < 0xfb {
        out.push(v as u8);
    } else if v <= 0xffff {
        out.push(0xfc);
        out.extend_from_slice(&(v as u16).to_le_bytes());
    } else if v <= 0xff_ffff {
        out.push(0xfd);
        out.push((v & 0xff) as u8);
        out.push(((v >> 8) & 0xff) as u8);
        out.push(((v >> 16) & 0xff) as u8);
    } else {
        out.push(0xfe);
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn parse_col_def(body: &[u8]) -> Result<MysqlColumn, MysqlError> {
    let (_, r) = read_lenenc_bytes(body)?; // catalog
    let (_, r) = read_lenenc_bytes(r)?; // schema
    let (_, r) = read_lenenc_bytes(r)?; // table
    let (_, r) = read_lenenc_bytes(r)?; // org_table
    let (name_b, r) = read_lenenc_bytes(r)?; // name
    let (_, r) = read_lenenc_bytes(r)?; // org_name
    if r.len() < 11 {
        return Err(MysqlError::Protocol("truncated column definition".into()));
    }
    let charsetnr = u16::from_le_bytes([r[1], r[2]]);
    let col_type = r[7];
    let flags = u16::from_le_bytes([r[8], r[9]]);
    let name = name_b
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    Ok(MysqlColumn {
        name,
        charsetnr,
        col_type,
        flags,
    })
}

/// Computes `mysql_native_password` scramble: `SHA1(pw) XOR SHA1(nonce || SHA1(SHA1(pw)))`.
pub fn mysql_native_scramble(password: &str, nonce: &[u8]) -> [u8; 20] {
    let s1 = sha1(password.as_bytes());
    let s2 = sha1(&s1);
    let mut in3 = Vec::with_capacity(nonce.len() + 20);
    in3.extend_from_slice(nonce);
    in3.extend_from_slice(&s2);
    let s3 = sha1(&in3);
    let mut out = [0u8; 20];
    for i in 0..20 {
        out[i] = s1[i] ^ s3[i];
    }
    out
}

/// Computes `caching_sha2_password` scramble: `XOR(SHA256(pw), SHA256(SHA256(SHA256(pw)), nonce))`.
pub fn mysql_sha2_scramble(password: &str, nonce: &[u8]) -> [u8; 32] {
    let s1 = sha256(password.as_bytes());
    let s2 = sha256(&s1);
    let mut in3 = Vec::with_capacity(32 + nonce.len());
    in3.extend_from_slice(&s2);
    in3.extend_from_slice(nonce);
    let s3 = sha256(&in3);
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = s1[i] ^ s3[i];
    }
    out
}

/// Pure safe-Rust MySQL / MariaDB v4.1+ client generic over any `Read + Write` stream.
pub struct MysqlClient<S: Read + Write = TcpStream> {
    stream: S,
    connection_id: u32,
    server_version: String,
    deprecate_eof: bool,
    in_tx: bool,
    broken: bool,
}

impl MysqlClient<TcpStream> {
    /// Connects over TCP and performs `HandshakeV10` -> `HandshakeResponse41`.
    pub fn connect(
        addr: impl ToSocketAddrs,
        user: &str,
        password: &str,
        database: &str,
        timeout: Option<Duration>,
    ) -> Result<Self, MysqlError> {
        let tcp = TcpStream::connect(addr).map_err(map_mysql_io)?;
        tcp.set_read_timeout(timeout).map_err(map_mysql_io)?;
        tcp.set_write_timeout(timeout).map_err(map_mysql_io)?;
        Self::handshake(tcp, user, password, database)
    }
}

impl<S: Read + Write> MysqlClient<S> {
    /// Performs the MySQL v4.1+ handshake over any connected stream.
    pub fn handshake(
        mut stream: S,
        user: &str,
        password: &str,
        database: &str,
    ) -> Result<Self, MysqlError> {
        let (_, greet) = read_packet(&mut stream)?;
        if greet.first() == Some(&0xff) {
            return Err(parse_err_packet(&greet));
        }
        if greet.first() != Some(&10) {
            return Err(MysqlError::Protocol("expected MySQL HandshakeV10 (protocol 10)".into()));
        }
        let (server_version, r) = read_cstr(&greet[1..])?;
        if r.len() < 13 {
            return Err(MysqlError::Protocol("truncated HandshakeV10".into()));
        }
        let connection_id = u32::from_le_bytes([r[0], r[1], r[2], r[3]]);
        let mut nonce = r[4..12].to_vec();
        let cap_low = u32::from_le_bytes([r[13], r[14], 0, 0]);
        let mut cap_high = 0u32;
        let mut plugin = String::from("mysql_native_password");
        if r.len() >= 31 {
            // HandshakeV10 after version C-string:
            // [0..4] conn_id, [4..12] auth_part1, [12] filler, [13..15] cap_low,
            // [15] charset, [16..18] status_flags, [18..20] cap_high,
            // [20] auth_plugin_data_len, [21..31] reserved(10), [31..] auth_part2 + plugin.
            cap_high = u32::from_le_bytes([0, 0, r[18], r[19]]);
            let auth_len = usize::from(r[20]);
            let r2 = &r[31..];
            let part2_len = if (cap_low | cap_high) & CLIENT_SECURE_CONNECTION != 0 {
                auth_len.saturating_sub(8).max(13)
            } else {
                0
            };
            let p2_end = part2_len.min(r2.len());
            if p2_end > 0 {
                let p2 = &r2[..p2_end];
                let trim = p2.iter().position(|&b| b == 0).unwrap_or(p2.len());
                nonce.extend_from_slice(&p2[..trim]);
            }
            if ((cap_low | cap_high) & CLIENT_PLUGIN_AUTH != 0) && r2.len() > p2_end {
                let pslice = &r2[p2_end..];
                let end = pslice.iter().position(|&b| b == 0).unwrap_or(pslice.len());
                if end > 0 {
                    plugin = String::from_utf8_lossy(&pslice[..end]).into_owned();
                }
            }
        }
        let server_caps = cap_low | cap_high;
        let deprecate_eof = (server_caps & CLIENT_DEPRECATE_EOF) != 0;
        let mut client_caps = CLIENT_LONG_PASSWORD
            | CLIENT_PROTOCOL_41
            | CLIENT_SECURE_CONNECTION
            | CLIENT_PLUGIN_AUTH;
        if deprecate_eof {
            client_caps |= CLIENT_DEPRECATE_EOF;
        }
        if !database.is_empty() {
            client_caps |= CLIENT_CONNECT_WITH_DB;
        }
        let auth_resp = if password.is_empty() {
            Vec::new()
        } else if plugin == "caching_sha2_password" {
            mysql_sha2_scramble(password, &nonce).to_vec()
        } else {
            mysql_native_scramble(password, &nonce).to_vec()
        };

        let mut resp = Vec::with_capacity(64 + user.len() + database.len() + auth_resp.len());
        resp.extend_from_slice(&client_caps.to_le_bytes());
        resp.extend_from_slice(&(MAX_PACKET_LEN as u32).to_le_bytes());
        resp.push(45); // utf8mb4_0900_ai_ci / utf8mb4
        resp.extend_from_slice(&[0u8; 23]);
        resp.extend_from_slice(user.as_bytes());
        resp.push(0);
        write_lenenc_int(&mut resp, auth_resp.len() as u64);
        resp.extend_from_slice(&auth_resp);
        if !database.is_empty() {
            resp.extend_from_slice(database.as_bytes());
            resp.push(0);
        }
        resp.extend_from_slice(plugin.as_bytes());
        resp.push(0);
        write_packet(&mut stream, 1, &resp)?;

        // Wait for OK (0x00), AuthMoreData (0x01), or AuthSwitchRequest (0xfe).
        loop {
            let (seq, pkt) = read_packet(&mut stream)?;
            match pkt.first().copied() {
                Some(0x00) => {
                    return Ok(Self {
                        stream,
                        connection_id,
                        server_version,
                        deprecate_eof,
                        in_tx: false,
                        broken: false,
                    });
                }
                Some(0x01) => {
                    // caching_sha2_password: 0x03 = fast auth ok (followed by OK packet), 0x04 = needs TLS/RSA.
                    match pkt.get(1).copied() {
                        Some(0x03) => continue,
                        Some(0x04) => {
                            return Err(MysqlError::Auth(
                                "caching_sha2_password full auth requires TLS or pre-cached auth".into(),
                            ));
                        }
                        other => {
                            return Err(MysqlError::Auth(format!("unexpected AuthMoreData {other:?}")));
                        }
                    }
                }
                Some(0xfe) => {
                    let (sw_plugin, sw_rest) = read_cstr(&pkt[1..])?;
                    let trim = sw_rest.iter().position(|&b| b == 0).unwrap_or(sw_rest.len());
                    let sw_nonce = &sw_rest[..trim];
                    let sw_resp = if password.is_empty() {
                        Vec::new()
                    } else if sw_plugin == "caching_sha2_password" {
                        mysql_sha2_scramble(password, sw_nonce).to_vec()
                    } else if sw_plugin == "mysql_native_password" {
                        mysql_native_scramble(password, sw_nonce).to_vec()
                    } else {
                        return Err(MysqlError::Auth(format!("unsupported auth plugin `{sw_plugin}`")));
                    };
                    write_packet(&mut stream, seq.wrapping_add(1), &sw_resp)?;
                }
                Some(0xff) => return Err(parse_err_packet(&pkt)),
                other => return Err(MysqlError::Auth(format!("unexpected auth packet {other:?}"))),
            }
        }
    }

    /// Server connection ID (`KILL QUERY <id>` target).
    pub fn connection_id(&self) -> u32 {
        self.connection_id
    }

    /// Server version string.
    pub fn server_version(&self) -> &str {
        &self.server_version
    }

    /// Whether this connection hit a fatal I/O or protocol error.
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// Whether an explicit transaction is open.
    pub fn in_tx(&self) -> bool {
        self.in_tx
    }

    /// Sends `COM_PING`.
    pub fn ping(&mut self) -> Result<(), MysqlError> {
        if self.broken {
            return Err(MysqlError::Io("MySQL connection is broken".into()));
        }
        if let Err(e) = write_packet(&mut self.stream, 0, &[COM_PING]) {
            self.broken = true;
            return Err(e);
        }
        let (_, pkt) = match read_packet(&mut self.stream) {
            Ok(p) => p,
            Err(e) => {
                self.broken = true;
                return Err(e);
            }
        };
        if pkt.first() == Some(&0x00) {
            Ok(())
        } else if pkt.first() == Some(&0xff) {
            Err(parse_err_packet(&pkt))
        } else {
            Err(MysqlError::Protocol("unexpected COM_PING reply".into()))
        }
    }

    /// Executes a SQL statement returning affected row count.
    pub fn exec(&mut self, sql: &str) -> Result<u64, MysqlError> {
        if self.broken {
            return Err(MysqlError::Io("MySQL connection is broken".into()));
        }
        let is_commit = crate::db_iface::is_commit_sql(sql);
        let mut payload = Vec::with_capacity(1 + sql.len());
        payload.push(COM_QUERY);
        payload.extend_from_slice(sql.as_bytes());
        if let Err(e) = write_packet(&mut self.stream, 0, &payload) {
            self.broken = true;
            if is_commit {
                return Err(MysqlError::CommitUncertain(format!("write failed during COMMIT: {e}")));
            }
            return Err(e);
        }
        let (_, pkt) = match read_packet(&mut self.stream) {
            Ok(p) => p,
            Err(e) => {
                self.broken = true;
                if is_commit {
                    return Err(MysqlError::CommitUncertain(format!("reply lost after COMMIT sent: {e}")));
                }
                return Err(e);
            }
        };
        match pkt.first().copied() {
            Some(0x00) => {
                let (affected, _) = read_lenenc_int(&pkt[1..])?;
                Ok(affected)
            }
            Some(0xff) => Err(parse_err_packet(&pkt)),
            Some(_) => {
                // Statement returned a result set: drain cleanly to keep wire aligned.
                let (col_count, rest) = read_lenenc_int(&pkt)?;
                if col_count == 0 || !rest.is_empty() {
                    self.broken = true;
                    return Err(MysqlError::Protocol("invalid column count in COM_QUERY reply".into()));
                }
                self.drain_result_set(col_count as usize)?;
                Ok(0)
            }
            None => Err(MysqlError::Protocol("empty COM_QUERY reply".into())),
        }
    }

    fn drain_result_set(&mut self, col_count: usize) -> Result<(), MysqlError> {
        for _ in 0..col_count {
            let (_, pkt) = read_packet(&mut self.stream).inspect_err(|_| self.broken = true)?;
            if pkt.first() == Some(&0xff) {
                return Err(parse_err_packet(&pkt));
            }
        }
        if !self.deprecate_eof {
            let (_, eof) = read_packet(&mut self.stream).inspect_err(|_| self.broken = true)?;
            if eof.first() == Some(&0xff) {
                return Err(parse_err_packet(&eof));
            }
            if !is_eof_or_ok(&eof, false) {
                self.broken = true;
                return Err(MysqlError::Protocol("expected EOF after MySQL column definitions".into()));
            }
        }
        loop {
            let (_, row) = read_packet(&mut self.stream).inspect_err(|_| self.broken = true)?;
            if row.first() == Some(&0xff) {
                return Err(parse_err_packet(&row));
            }
            if is_eof_or_ok(&row, self.deprecate_eof) {
                return Ok(());
            }
        }
    }

    /// Executes a `COM_QUERY` and buffers all rows.
    pub fn query(&mut self, sql: &str) -> Result<Vec<DbRow>, MysqlError> {
        let mut cur = self.query_stream(sql, CancelToken::new())?;
        let mut out = Vec::new();
        while let Some(r) = cur.next_row().map_err(|e| match e.code {
            DbErrorCode::Cancelled => MysqlError::Cancelled(e.message),
            _ => MysqlError::Protocol(e.message),
        })? {
            out.push(r);
        }
        Ok(out)
    }

    /// Opens a row-by-row streaming cursor over `COM_QUERY`.
    pub fn query_stream<'a>(
        &'a mut self,
        sql: &str,
        cancel: CancelToken,
    ) -> Result<MysqlCursor<'a, S>, MysqlError> {
        if self.broken {
            return Err(MysqlError::Io("MySQL connection is broken".into()));
        }
        let mut payload = Vec::with_capacity(1 + sql.len());
        payload.push(COM_QUERY);
        payload.extend_from_slice(sql.as_bytes());
        if let Err(e) = write_packet(&mut self.stream, 0, &payload) {
            self.broken = true;
            return Err(e);
        }
        let (_, pkt) = match read_packet(&mut self.stream) {
            Ok(p) => p,
            Err(e) => {
                self.broken = true;
                return Err(e);
            }
        };
        if pkt.first() == Some(&0xff) {
            return Err(parse_err_packet(&pkt));
        }
        if pkt.first() == Some(&0x00) {
            return Ok(MysqlCursor {
                client: self,
                cols: Vec::new(),
                names: Vec::new(),
                cancel,
                done: true,
                closed: false,
            });
        }
        let (col_count, rest) = read_lenenc_int(&pkt)?;
        if col_count == 0 || !rest.is_empty() {
            self.broken = true;
            return Err(MysqlError::Protocol("invalid column count in COM_QUERY reply".into()));
        }
        let mut cols = Vec::with_capacity((col_count as usize).min(256));
        for _ in 0..col_count {
            let (_, cdef) = read_packet(&mut self.stream).inspect_err(|_| self.broken = true)?;
            if cdef.first() == Some(&0xff) {
                return Err(parse_err_packet(&cdef));
            }
            cols.push(parse_col_def(&cdef)?);
        }
        if !self.deprecate_eof {
            let (_, eof) = read_packet(&mut self.stream).inspect_err(|_| self.broken = true)?;
            if eof.first() == Some(&0xff) {
                return Err(parse_err_packet(&eof));
            }
            if !is_eof_or_ok(&eof, false) {
                self.broken = true;
                return Err(MysqlError::Protocol("expected EOF after MySQL column definitions".into()));
            }
        }
        let names = cols.iter().map(|c| c.name.clone()).collect();
        Ok(MysqlCursor {
            client: self,
            cols,
            names,
            cancel,
            done: false,
            closed: false,
        })
    }

    /// Prepares a binary-protocol statement (`COM_STMT_PREPARE`), returning `stmt_id`.
    pub fn prepare_stmt(&mut self, sql: &str) -> Result<u32, MysqlError> {
        let mut payload = Vec::with_capacity(1 + sql.len());
        payload.push(COM_STMT_PREPARE);
        payload.extend_from_slice(sql.as_bytes());
        write_packet(&mut self.stream, 0, &payload)?;
        let (_, ok) = read_packet(&mut self.stream)?;
        if ok.first() == Some(&0xff) {
            return Err(parse_err_packet(&ok));
        }
        if ok.first() != Some(&0x00) || ok.len() < 12 {
            return Err(MysqlError::Protocol("invalid COM_STMT_PREPARE response".into()));
        }
        let stmt_id = u32::from_le_bytes([ok[1], ok[2], ok[3], ok[4]]);
        let num_cols = u16::from_le_bytes([ok[5], ok[6]]) as usize;
        let num_params = u16::from_le_bytes([ok[7], ok[8]]) as usize;
        if num_params > 0 {
            for _ in 0..num_params {
                let (_, pkt) = read_packet(&mut self.stream).inspect_err(|_| self.broken = true)?;
                if pkt.first() == Some(&0xff) {
                    return Err(parse_err_packet(&pkt));
                }
            }
            if !self.deprecate_eof {
                let (_, eof) = read_packet(&mut self.stream).inspect_err(|_| self.broken = true)?;
                if eof.first() == Some(&0xff) {
                    return Err(parse_err_packet(&eof));
                }
                if !is_eof_or_ok(&eof, false) {
                    self.broken = true;
                    return Err(MysqlError::Protocol("expected EOF after prepared statement params".into()));
                }
            }
        }
        if num_cols > 0 {
            for _ in 0..num_cols {
                let (_, pkt) = read_packet(&mut self.stream).inspect_err(|_| self.broken = true)?;
                if pkt.first() == Some(&0xff) {
                    return Err(parse_err_packet(&pkt));
                }
            }
            if !self.deprecate_eof {
                let (_, eof) = read_packet(&mut self.stream).inspect_err(|_| self.broken = true)?;
                if eof.first() == Some(&0xff) {
                    return Err(parse_err_packet(&eof));
                }
                if !is_eof_or_ok(&eof, false) {
                    self.broken = true;
                    return Err(MysqlError::Protocol("expected EOF after prepared statement columns".into()));
                }
            }
        }
        Ok(stmt_id)
    }

    /// Closes a prepared statement (`COM_STMT_CLOSE`).
    pub fn close_stmt(&mut self, stmt_id: u32) -> Result<(), MysqlError> {
        let mut payload = [0u8; 5];
        payload[0] = COM_STMT_CLOSE;
        payload[1..5].copy_from_slice(&stmt_id.to_le_bytes());
        write_packet(&mut self.stream, 0, &payload)
    }

    /// Executes a prepared statement (`COM_STMT_EXECUTE`) with typed parameters.
    pub fn execute_stmt(&mut self, stmt_id: u32, params: &[DbValue]) -> Result<u64, MysqlError> {
        let mut payload = Vec::with_capacity(16 + params.len() * 12);
        payload.push(COM_STMT_EXECUTE);
        payload.extend_from_slice(&stmt_id.to_le_bytes());
        payload.push(0); // CURSOR_TYPE_NO_CURSOR
        payload.extend_from_slice(&1u32.to_le_bytes()); // iteration count
        if !params.is_empty() {
            let mut null_bitmap = vec![0u8; params.len().div_ceil(8)];
            for (idx, p) in params.iter().enumerate() {
                if matches!(p, DbValue::Null) {
                    null_bitmap[idx / 8] |= 1 << (idx % 8);
                }
            }
            payload.extend_from_slice(&null_bitmap);
            payload.push(1); // new-params-bind-flag
            for p in params {
                match p {
                    DbValue::Null => payload.extend_from_slice(&[6, 0]), // NULL
                    DbValue::Bool(_) => payload.extend_from_slice(&[1, 0]), // TINYINT
                    DbValue::I64(_) => payload.extend_from_slice(&[8, 0]), // LONGLONG
                    DbValue::F64(_) => payload.extend_from_slice(&[5, 0]), // DOUBLE
                    DbValue::Text(_) => payload.extend_from_slice(&[0xfd, 0]), // VAR_STRING
                    DbValue::Bytes(_) => payload.extend_from_slice(&[0xfc, 0]), // BLOB
                }
            }
            for p in params {
                match p {
                    DbValue::Null => {}
                    DbValue::Bool(b) => payload.push(u8::from(*b)),
                    DbValue::I64(i) => payload.extend_from_slice(&i.to_le_bytes()),
                    DbValue::F64(f) => payload.extend_from_slice(&f.to_le_bytes()),
                    DbValue::Text(s) => {
                        write_lenenc_int(&mut payload, s.len() as u64);
                        payload.extend_from_slice(s.as_bytes());
                    }
                    DbValue::Bytes(b) => {
                        write_lenenc_int(&mut payload, b.len() as u64);
                        payload.extend_from_slice(b);
                    }
                }
            }
        }
        write_packet(&mut self.stream, 0, &payload)?;
        let (_, pkt) = read_packet(&mut self.stream)?;
        match pkt.first().copied() {
            Some(0x00) => {
                let (affected, _) = read_lenenc_int(&pkt[1..])?;
                Ok(affected)
            }
            Some(0xff) => Err(parse_err_packet(&pkt)),
            Some(_) => {
                let (col_count, _) = read_lenenc_int(&pkt)?;
                self.drain_result_set(col_count as usize)?;
                Ok(0)
            }
            None => Err(MysqlError::Protocol("empty COM_STMT_EXECUTE reply".into())),
        }
    }

    /// Begins a transaction (`START TRANSACTION`).
    pub fn begin(&mut self) -> Result<(), MysqlError> {
        let _ = self.exec("START TRANSACTION")?;
        self.in_tx = true;
        Ok(())
    }

    /// Commits the current transaction.
    pub fn commit(&mut self) -> Result<(), MysqlError> {
        let res = self.exec("COMMIT");
        if res.is_ok() || self.broken {
            self.in_tx = false;
        }
        res.map(|_| ())
    }

    /// Rolls back the current transaction.
    pub fn rollback(&mut self) -> Result<(), MysqlError> {
        let res = self.exec("ROLLBACK");
        if res.is_ok() || self.broken {
            self.in_tx = false;
        }
        res.map(|_| ())
    }

    /// Begins a scoped RAII transaction (auto-rolls back on drop).
    pub fn begin_tx(&mut self) -> Result<MysqlTx<'_, S>, MysqlError> {
        self.begin()?;
        Ok(MysqlTx {
            client: self,
            finished: false,
        })
    }

    /// Inspects `information_schema.columns` for schema drift checking.
    pub fn inspect_table_schema(&mut self, table: &str) -> Result<StructSchema, MysqlError> {
        let esc = table.replace('\'', "''");
        let sql = format!(
            "SELECT column_name, data_type, is_nullable FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = '{esc}' ORDER BY ordinal_position"
        );
        let rows = self.query(&sql)?;
        if rows.is_empty() {
            return Err(MysqlError::SchemaDrift(format!("table `{table}` not found")));
        }
        let mut fields = Vec::with_capacity(rows.len());
        for row in rows {
            let name = match row.values.first() {
                Some(DbValue::Text(s)) => s.clone(),
                _ => return Err(MysqlError::Protocol("bad column_name".into())),
            };
            let dt = match row.values.get(1) {
                Some(DbValue::Text(s)) => s.to_ascii_lowercase(),
                _ => String::new(),
            };
            let nul = matches!(row.values.get(2), Some(DbValue::Text(s)) if s.eq_ignore_ascii_case("YES"));
            let ty = match dt.as_str() {
                "tinyint" | "bit" | "bool" | "boolean" => FieldType::Bool,
                "smallint" | "mediumint" | "int" | "integer" | "bigint" => FieldType::I64,
                "float" | "double" | "decimal" | "numeric" => FieldType::F64,
                "blob" | "tinyblob" | "mediumblob" | "longblob" | "binary" | "varbinary" => {
                    FieldType::Bytes
                }
                _ => FieldType::Text,
            };
            fields.push(SchemaField {
                name,
                ty,
                nullable: nul,
                default_val: None,
            });
        }
        Ok(StructSchema {
            name: table.to_owned(),
            fields,
        })
    }

    /// Sends `KILL QUERY <connection_id>` over a fresh side-channel connection.
    pub fn kill_query(
        &self,
        addr: impl ToSocketAddrs,
        user: &str,
        password: &str,
    ) -> Result<(), MysqlError> {
        let mut killer = MysqlClient::connect(addr, user, password, "", Some(Duration::from_secs(5)))?;
        let _ = killer.exec(&format!("KILL QUERY {}", self.connection_id))?;
        killer.close();
        Ok(())
    }

    /// Sends `COM_QUIT`.
    pub fn close(mut self) {
        let _ = write_packet(&mut self.stream, 0, &[COM_QUIT]);
    }
}

fn is_eof_or_ok(pkt: &[u8], deprecate_eof: bool) -> bool {
    match pkt.first() {
        Some(0xfe) if deprecate_eof => pkt.len() >= 7,
        Some(0xfe) => pkt.len() < 9,
        _ => false,
    }
}

/// Scoped RAII MySQL transaction.
pub struct MysqlTx<'a, S: Read + Write> {
    client: &'a mut MysqlClient<S>,
    finished: bool,
}

impl<S: Read + Write> MysqlTx<'_, S> {
    /// Executes a SQL statement within this transaction.
    pub fn exec(&mut self, sql: &str) -> Result<u64, MysqlError> {
        self.client.exec(sql)
    }

    /// Commits explicitly.
    pub fn commit(mut self) -> Result<(), MysqlError> {
        self.finished = true;
        self.client.commit()
    }

    /// Rolls back explicitly.
    pub fn rollback(mut self) -> Result<(), MysqlError> {
        self.finished = true;
        self.client.rollback()
    }
}

impl<S: Read + Write> Drop for MysqlTx<'_, S> {
    fn drop(&mut self) {
        if !self.finished && !self.client.is_broken() && self.client.in_tx() {
            let _ = self.client.rollback();
        }
    }
}

/// Streaming row-by-row MySQL text-protocol cursor honoring [`CancelToken`].
pub struct MysqlCursor<'a, S: Read + Write> {
    client: &'a mut MysqlClient<S>,
    cols: Vec<MysqlColumn>,
    names: Vec<String>,
    cancel: CancelToken,
    done: bool,
    closed: bool,
}

impl<S: Read + Write> DbCursor for MysqlCursor<'_, S> {
    fn columns(&self) -> &[String] {
        &self.names
    }

    fn next_row(&mut self) -> Result<Option<DbRow>, DbErr> {
        if self.closed {
            return Err(DbErr::new(DbErrorCode::FinalizedHandle, "MySQL cursor closed"));
        }
        if self.cancel.is_cancelled() {
            self.client.broken = true; // Drop unread stream cleanly so pool evicts socket.
            self.closed = true;
            return Err(DbErr::new(DbErrorCode::Cancelled, "MySQL stream cancelled"));
        }
        if self.done {
            return Ok(None);
        }
        let (_, pkt) = match read_packet(&mut self.client.stream) {
            Ok(p) => p,
            Err(e) => {
                self.client.broken = true;
                self.done = true;
                return Err(DbErr::from(e));
            }
        };
        if pkt.first() == Some(&0xff) {
            self.done = true;
            return Err(DbErr::from(parse_err_packet(&pkt)));
        }
        if is_eof_or_ok(&pkt, self.client.deprecate_eof) {
            self.done = true;
            return Ok(None);
        }
        let mut cur = pkt.as_slice();
        let mut values = Vec::with_capacity(self.cols.len());
        for col in &self.cols {
            let (cell, rest) = read_lenenc_bytes(cur).map_err(DbErr::from)?;
            cur = rest;
            let val = match cell {
                None => DbValue::Null,
                Some(b) => decode_mysql_text(col.col_type, col.charsetnr, col.flags, &b),
            };
            values.push(val);
        }
        Ok(Some(DbRow {
            columns: self.names.clone(),
            values,
        }))
    }

    fn cancel(&mut self) {
        self.cancel.cancel();
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if !self.done && !self.client.is_broken() {
            if self.cancel.is_cancelled() {
                self.client.broken = true;
            } else {
                while !self.done {
                    match read_packet(&mut self.client.stream) {
                        Ok((_, pkt)) if is_eof_or_ok(&pkt, self.client.deprecate_eof) => {
                            self.done = true;
                        }
                        Ok((_, pkt)) if pkt.first() == Some(&0xff) => {
                            self.done = true;
                        }
                        Ok(_) => {}
                        Err(_) => {
                            self.client.broken = true;
                            break;
                        }
                    }
                }
            }
        }
    }
}

impl<S: Read + Write> Drop for MysqlCursor<'_, S> {
    fn drop(&mut self) {
        self.close();
    }
}

fn decode_mysql_text(col_type: u8, charsetnr: u16, flags: u16, b: &[u8]) -> DbValue {
    const BINARY_CHARSET: u16 = 63;
    const BINARY_FLAG: u16 = 0x0080;
    match col_type {
        1 | 2 | 3 | 8 | 9 | 13 => {
            let s = String::from_utf8_lossy(b);
            s.parse::<i64>()
                .map(DbValue::I64)
                .unwrap_or_else(|_| DbValue::Text(s.into_owned()))
        }
        4 | 5 | 0 | 0xf6 => {
            let s = String::from_utf8_lossy(b);
            s.parse::<f64>()
                .map(DbValue::F64)
                .unwrap_or_else(|_| DbValue::Text(s.into_owned()))
        }
        // In MySQL/MariaDB wire protocol, TEXT and BLOB share 0xf9..=0xfc and
        // VARCHAR/VARBINARY/CHAR/BINARY share 0x0f/0xfd/0xfe; charsetnr == 63
        // identifies true binary byte columns (whereas utf8mb4_bin sets BINARY_FLAG
        // with a non-63 charset). Allow charsetnr == 0 + BINARY_FLAG for synthetic frames.
        0xf9..=0xfc => {
            if charsetnr == BINARY_CHARSET {
                DbValue::Bytes(b.to_vec())
            } else {
                DbValue::Text(String::from_utf8_lossy(b).into_owned())
            }
        }
        0x0f | 0xfd | 0xfe => {
            if charsetnr == BINARY_CHARSET || (charsetnr == 0 && (flags & BINARY_FLAG) != 0) {
                DbValue::Bytes(b.to_vec())
            } else {
                DbValue::Text(String::from_utf8_lossy(b).into_owned())
            }
        }
        _ => DbValue::Text(String::from_utf8_lossy(b).into_owned()),
    }
}

fn bind_mysql_params(sql: &str, params: &[DbValue]) -> Result<String, DbErr> {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + params.len() * 12);
    let mut i = 0;
    let mut next_idx = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Line comments: `--` or `#`
        if (b == b'-' && bytes.get(i + 1) == Some(&b'-')) || b == b'#' {
            while i < bytes.len() {
                let ch = sql[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
                out.push(ch);
                i += ch.len_utf8();
                if ch == '\n' {
                    break;
                }
            }
            continue;
        }
        // Block comments: `/* ... */`
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            out.push_str("/*");
            i += 2;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    out.push_str("*/");
                    i += 2;
                    closed = true;
                    break;
                }
                let ch = sql[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
                out.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err(DbErr::new(DbErrorCode::InvalidSql, "unterminated block comment in SQL"));
            }
            continue;
        }
        // Single-quoted string literal (`\'`, `\\`, `''` escapes; preserves UTF-8)
        if b == b'\'' {
            out.push('\'');
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push('\\');
                    i += 1;
                    let esc = sql[i..]
                        .chars()
                        .next()
                        .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
                    out.push(esc);
                    i += esc.len_utf8();
                    continue;
                }
                if bytes[i] == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        out.push_str("''");
                        i += 2;
                        continue;
                    }
                    out.push('\'');
                    i += 1;
                    closed = true;
                    break;
                }
                let ch = sql[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
                out.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err(DbErr::new(DbErrorCode::InvalidSql, "unterminated string literal in SQL"));
            }
            continue;
        }
        // Backtick-quoted identifier (`` `` `` escape)
        if b == b'`' {
            out.push('`');
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'`' {
                    if bytes.get(i + 1) == Some(&b'`') {
                        out.push_str("``");
                        i += 2;
                        continue;
                    }
                    out.push('`');
                    i += 1;
                    closed = true;
                    break;
                }
                let ch = sql[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
                out.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err(DbErr::new(DbErrorCode::InvalidSql, "unterminated backtick identifier in SQL"));
            }
            continue;
        }
        // Double-quoted identifier / string (`\"`, `\\`, `""` escapes)
        if b == b'"' {
            out.push('"');
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push('\\');
                    i += 1;
                    let esc = sql[i..]
                        .chars()
                        .next()
                        .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
                    out.push(esc);
                    i += esc.len_utf8();
                    continue;
                }
                if bytes[i] == b'"' {
                    if bytes.get(i + 1) == Some(&b'"') {
                        out.push_str("\"\"");
                        i += 2;
                        continue;
                    }
                    out.push('"');
                    i += 1;
                    closed = true;
                    break;
                }
                let ch = sql[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8 in SQL"))?;
                out.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err(DbErr::new(DbErrorCode::InvalidSql, "unterminated quoted identifier in SQL"));
            }
            continue;
        }
        if b == b'?' {
            let val = params
                .get(next_idx)
                .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "missing MySQL param"))?;
            next_idx += 1;
            match val {
                DbValue::Null => out.push_str("NULL"),
                DbValue::Bool(v) => out.push(if *v { '1' } else { '0' }),
                DbValue::I64(v) => out.push_str(&v.to_string()),
                DbValue::F64(v) => {
                    if !v.is_finite() {
                        return Err(DbErr::new(
                            DbErrorCode::RangeError,
                            "non-finite f64 in MySQL binding",
                        ));
                    }
                    out.push_str(&format!("{v:?}"));
                }
                DbValue::Text(s) => {
                    out.push('\'');
                    for ch in s.chars() {
                        match ch {
                            '\\' => out.push_str("\\\\"),
                            '\'' => out.push_str("\\'"),
                            '\0' => out.push_str("\\0"),
                            '\n' => out.push_str("\\n"),
                            '\r' => out.push_str("\\r"),
                            c => out.push(c),
                        }
                    }
                    out.push('\'');
                }
                DbValue::Bytes(data) => {
                    out.push_str("X'");
                    for byte in data {
                        out.push_str(&format!("{byte:02X}"));
                    }
                    out.push('\'');
                }
            }
            i += 1;
            continue;
        }
        let ch = sql[i..]
            .chars()
            .next()
            .ok_or_else(|| DbErr::new(DbErrorCode::InvalidSql, "invalid UTF-8"))?;
        out.push(ch);
        i += ch.len_utf8();
    }
    if next_idx != params.len() {
        return Err(DbErr::new(
            DbErrorCode::InvalidSql,
            format!("unused MySQL parameter(s): expected {next_idx}, got {}", params.len()),
        ));
    }
    Ok(out)
}

struct MysqlPoolInner {
    idle: Vec<MysqlClient<TcpStream>>,
    live: usize,
}

/// Bounded MySQL connection pool with `COM_PING` checks, dirty-tx rollback, and eviction.
pub struct MysqlPool {
    addr: String,
    user: String,
    password: String,
    database: String,
    timeout: Option<Duration>,
    max_size: usize,
    state: Arc<(Mutex<MysqlPoolInner>, Condvar)>,
}

impl MysqlPool {
    /// Creates a bounded MySQL pool capped at `max_size`.
    pub fn new(
        addr: impl Into<String>,
        user: impl Into<String>,
        password: impl Into<String>,
        database: impl Into<String>,
        timeout: Option<Duration>,
        max_size: usize,
    ) -> Result<Self, MysqlError> {
        if max_size == 0 {
            return Err(MysqlError::Protocol("MysqlPool max_size must be >= 1".into()));
        }
        Ok(Self {
            addr: addr.into(),
            user: user.into(),
            password: password.into(),
            database: database.into(),
            timeout,
            max_size,
            state: Arc::new((
                Mutex::new(MysqlPoolInner {
                    idle: Vec::new(),
                    live: 0,
                }),
                Condvar::new(),
            )),
        })
    }

    /// Acquires a healthy MySQL connection before `timeout`.
    pub fn acquire(&self, timeout: Duration) -> Result<MysqlPooledConn<'_>, MysqlError> {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let (maybe, create) = {
                let (mu, cv) = &*self.state;
                let mut g = mu
                    .lock()
                    .map_err(|_| MysqlError::Protocol("mysql pool poisoned".into()))?;
                if let Some(c) = g.idle.pop() {
                    (Some(c), false)
                } else if g.live < self.max_size {
                    g.live += 1;
                    (None, true)
                } else if let Some(dl) = deadline {
                    let now = Instant::now();
                    if now >= dl {
                        return Err(MysqlError::Timeout("mysql pool checkout timed out".into()));
                    }
                    let _ = cv.wait_timeout(g, dl - now);
                    continue;
                } else {
                    drop(cv.wait(g));
                    continue;
                }
            };
            if let Some(mut c) = maybe {
                if !c.is_broken() && c.ping().is_ok() {
                    return Ok(MysqlPooledConn {
                        pool: self,
                        conn: Some(c),
                    });
                }
                c.close();
                self.decrement_live();
                continue;
            }
            if create {
                match MysqlClient::connect(
                    &self.addr,
                    &self.user,
                    &self.password,
                    &self.database,
                    self.timeout,
                ) {
                    Ok(c) => {
                        return Ok(MysqlPooledConn {
                            pool: self,
                            conn: Some(c),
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

    /// Returns `(idle, live)`.
    pub fn counts(&self) -> (usize, usize) {
        let (mu, _) = &*self.state;
        let g = mu.lock().unwrap_or_else(|p| p.into_inner());
        (g.idle.len(), g.live)
    }

    fn decrement_live(&self) {
        let (mu, cv) = &*self.state;
        let mut g = mu.lock().unwrap_or_else(|p| p.into_inner());
        g.live = g.live.saturating_sub(1);
        cv.notify_one();
    }

    fn return_conn(&self, mut c: MysqlClient<TcpStream>) {
        if !c.is_broken() && c.in_tx() && c.rollback().is_err() {
            c.broken = true;
        }
        if c.is_broken() {
            c.close();
            self.decrement_live();
            return;
        }
        let (mu, cv) = &*self.state;
        let mut g = mu.lock().unwrap_or_else(|p| p.into_inner());
        g.idle.push(c);
        cv.notify_one();
    }
}

/// Pooled MySQL lease guard.
pub struct MysqlPooledConn<'a> {
    pool: &'a MysqlPool,
    conn: Option<MysqlClient<TcpStream>>,
}

impl std::ops::Deref for MysqlPooledConn<'_> {
    type Target = MysqlClient<TcpStream>;
    fn deref(&self) -> &Self::Target {
        self.conn.as_ref().expect("live mysql conn")
    }
}

impl std::ops::DerefMut for MysqlPooledConn<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.conn.as_mut().expect("live mysql conn")
    }
}

impl Drop for MysqlPooledConn<'_> {
    fn drop(&mut self) {
        if let Some(c) = self.conn.take() {
            self.pool.return_conn(c);
        }
    }
}

/// [`DbProvider`] adapter backed by [`MysqlClient`].
pub struct MysqlProvider<S: Read + Write = TcpStream> {
    client: MysqlClient<S>,
}

impl<S: Read + Write> MysqlProvider<S> {
    /// Wraps a connected [`MysqlClient`].
    pub fn new(client: MysqlClient<S>) -> Self {
        Self { client }
    }

    /// Mutable access to underlying client.
    pub fn client_mut(&mut self) -> &mut MysqlClient<S> {
        &mut self.client
    }
}

impl<S: Read + Write> DbProvider for MysqlProvider<S> {
    fn dialect(&self) -> DbDialect {
        DbDialect::Mysql
    }

    fn exec(&mut self, sql: &str, params: &[DbValue]) -> Result<u64, DbErr> {
        let bound = bind_mysql_params(sql, params)?;
        self.client.exec(&bound).map_err(DbErr::from)
    }

    fn query(&mut self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, DbErr> {
        let bound = bind_mysql_params(sql, params)?;
        self.client.query(&bound).map_err(DbErr::from)
    }

    fn query_stream<'a>(
        &'a mut self,
        sql: &str,
        params: &[DbValue],
        _batch_size: u32,
        cancel: CancelToken,
    ) -> Result<Box<dyn DbCursor + 'a>, DbErr> {
        let bound = bind_mysql_params(sql, params)?;
        let cur = self.client.query_stream(&bound, cancel).map_err(DbErr::from)?;
        Ok(Box::new(cur))
    }

    fn bulk_load(
        &mut self,
        table: &str,
        columns: &[&str],
        rows: &[Vec<DbValue>],
    ) -> Result<u64, DbErr> {
        if rows.is_empty() {
            return Ok(0);
        }
        let already_tx = self.client.in_tx();
        if !already_tx {
            self.begin()?;
        }
        let mut total = 0u64;
        for chunk in rows.chunks(256) {
            let mut sql = format!("INSERT INTO {table} ({}) VALUES ", columns.join(", "));
            let mut flat = Vec::with_capacity(chunk.len() * columns.len());
            for (ri, r) in chunk.iter().enumerate() {
                if r.len() != columns.len() {
                    if !already_tx {
                        let _ = self.rollback();
                    }
                    return Err(DbErr::new(
                        DbErrorCode::InvalidSql,
                        format!("bulk_load row width {} != column count {}", r.len(), columns.len()),
                    ));
                }
                if ri > 0 {
                    sql.push_str(", ");
                }
                sql.push('(');
                sql.push_str(&vec!["?"; columns.len()].join(", "));
                sql.push(')');
                flat.extend_from_slice(r);
            }
            match self.exec(&sql, &flat) {
                Ok(n) => total += n,
                Err(e) => {
                    if !already_tx {
                        let _ = self.rollback();
                    }
                    return Err(e);
                }
            }
        }
        if !already_tx {
            self.commit()?;
        }
        Ok(total)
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
        let rows = self.query("SELECT version FROM _slime_schema_version WHERE id = ?", &[DbValue::I64(1)])?;
        match rows.first().and_then(|r| r.values.first()) {
            Some(DbValue::I64(v)) => Ok((*v).max(0) as u32),
            _ => Ok(0),
        }
    }

    fn set_schema_version(&mut self, version: u32) -> Result<(), DbErr> {
        self.exec(
            "REPLACE INTO _slime_schema_version (id, version) VALUES (?, ?)",
            &[DbValue::I64(1), DbValue::I64(i64::from(version))],
        )?;
        Ok(())
    }

    fn inspect_table(&mut self, table: &str) -> Result<StructSchema, DbErr> {
        self.client.inspect_table_schema(table).map_err(DbErr::from)
    }
}

// --- Pure safe-Rust SHA-1 (RFC 3174, solely for mysql_native_password) and SHA-256 ---

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let b = i * 4;
            *slot = u32::from_be_bytes([chunk[b], chunk[b + 1], chunk[b + 2], chunk[b + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let tmp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        for (s, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut out = [0u8; 20];
    for (i, w) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }
    out
}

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
            *slot = u32::from_be_bytes([chunk[b], chunk[b + 1], chunk[b + 2], chunk[b + 3]]);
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
