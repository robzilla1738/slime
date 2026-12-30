//! Pure safe-Rust Redis RESP2/RESP3 wire client, streaming `SCAN` cursor with
//! cancellation, `WATCH`/`MULTI`/`EXEC` transactions with `CommitUncertain` tracking,
//! queue/stream commands (`RPUSH`/`LPOP`/`XADD`/`XREAD`/`XACK`), and bounded pooling.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::db_iface::{
    CancelToken, DbCursor, DbDialect, DbErr, DbErrorCode, DbProvider, DbRow, DbValue,
};
use crate::migrate::{FieldType, SchemaField, StructSchema};

const MAX_RESP_DEPTH: usize = 16;
const MAX_RESP_BULK: usize = 64 * 1024 * 1024;
const MAX_RESP_ELEMS: usize = 1_000_000;
const MAX_RESP_LINE: usize = 1024 * 1024;

/// Redis wire protocol error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RedisError {
    /// Socket or stream failure before an ambiguous `EXEC`.
    Io(String),
    /// Malformed or oversized RESP2/RESP3 frame.
    Protocol(String),
    /// Server returned an error reply (`-ERR ...`).
    Server(String),
    /// Timeout waiting for response or pool slot.
    Timeout(String),
    /// Connection broke after `EXEC` bytes were written; outcome is unknown.
    CommitUncertain(String),
    /// Caller cancelled an active `SCAN` stream.
    Cancelled(String),
}

impl fmt::Display for RedisError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) => write!(f, "Redis I/O error: {m}"),
            Self::Protocol(m) => write!(f, "Redis protocol error: {m}"),
            Self::Server(m) => write!(f, "Redis server error: {m}"),
            Self::Timeout(m) => write!(f, "Redis timeout: {m}"),
            Self::CommitUncertain(m) => write!(f, "Redis EXEC outcome uncertain: {m}"),
            Self::Cancelled(m) => write!(f, "Redis cancelled: {m}"),
        }
    }
}

impl std::error::Error for RedisError {}

impl From<RedisError> for DbErr {
    fn from(e: RedisError) -> Self {
        match e {
            RedisError::Io(m) => DbErr::new(DbErrorCode::Io, m),
            RedisError::Protocol(m) => DbErr::new(DbErrorCode::InvalidSql, m),
            RedisError::Server(m) => DbErr::new(DbErrorCode::Other, m),
            RedisError::Timeout(m) => DbErr::new(DbErrorCode::TimedOut, m),
            RedisError::CommitUncertain(m) => DbErr::new(DbErrorCode::CommitUncertain, m),
            RedisError::Cancelled(m) => DbErr::new(DbErrorCode::Cancelled, m),
        }
    }
}

/// Decoded RESP2 / RESP3 value.
#[derive(Clone, Debug, PartialEq)]
pub enum RespValue {
    /// Simple string (`+OK`).
    SimpleString(String),
    /// Error string (`-ERR ...`).
    Error(String),
    /// Signed 64-bit integer (`:42`).
    Integer(i64),
    /// Binary bulk string (`$len\r\n...`).
    Bulk(Vec<u8>),
    /// RESP2/RESP3 nil (`$-1`, `*-1`, `_`).
    Null,
    /// RESP3 boolean (`#t`/`#f`).
    Bool(bool),
    /// RESP3 double (`,3.14`).
    Double(f64),
    /// Array (`*n`) or RESP3 set (`~n`).
    Array(Vec<RespValue>),
    /// RESP3 map (`%n` key-value pairs).
    Map(Vec<(RespValue, RespValue)>),
}

impl RespValue {
    /// Returns UTF-8 string view for `SimpleString` or `Bulk`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::SimpleString(s) => Some(s.as_str()),
            Self::Bulk(b) => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    /// Converts this value into a provider-neutral [`DbValue`].
    pub fn to_db_value(&self) -> DbValue {
        match self {
            Self::Null => DbValue::Null,
            Self::Bool(b) => DbValue::Bool(*b),
            Self::Integer(i) => DbValue::I64(*i),
            Self::Double(f) => DbValue::F64(*f),
            Self::SimpleString(s) | Self::Error(s) => DbValue::Text(s.clone()),
            Self::Bulk(b) => match std::str::from_utf8(b) {
                Ok(s) => DbValue::Text(s.to_owned()),
                Err(_) => DbValue::Bytes(b.clone()),
            },
            Self::Array(_) | Self::Map(_) => DbValue::Text(format!("{self:?}")),
        }
    }
}

/// Encodes one Redis command as a RESP2 array of bulk strings.
pub fn encode_resp_command(args: &[&[u8]]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        out.extend_from_slice(format!("${}\r\n", arg.len()).as_bytes());
        out.extend_from_slice(arg);
        out.extend_from_slice(b"\r\n");
    }
    out
}

fn read_crlf_line<R: BufRead>(r: &mut R) -> Result<String, RedisError> {
    let mut buf = Vec::new();
    loop {
        let avail = r.fill_buf().map_err(map_redis_io)?;
        if avail.is_empty() {
            return Err(RedisError::Io("unexpected EOF reading RESP line".into()));
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            if buf.len() + pos + 1 > MAX_RESP_LINE {
                return Err(RedisError::Protocol("RESP line exceeds maximum length".into()));
            }
            buf.extend_from_slice(&avail[..=pos]);
            r.consume(pos + 1);
            break;
        }
        let n = avail.len();
        if buf.len() + n > MAX_RESP_LINE {
            return Err(RedisError::Protocol("RESP line exceeds maximum length".into()));
        }
        buf.extend_from_slice(avail);
        r.consume(n);
    }
    if !buf.ends_with(b"\r\n") {
        return Err(RedisError::Protocol("RESP line missing CRLF terminator".into()));
    }
    buf.truncate(buf.len() - 2);
    String::from_utf8(buf).map_err(|_| RedisError::Protocol("non-UTF-8 RESP line".into()))
}

/// Reads and strictly bounds-checks a single RESP2/RESP3 frame.
pub fn read_resp_value<R: BufRead>(r: &mut R) -> Result<RespValue, RedisError> {
    read_resp_value_inner(r, 0)
}

fn read_resp_value_inner<R: BufRead>(r: &mut R, depth: usize) -> Result<RespValue, RedisError> {
    if depth > MAX_RESP_DEPTH {
        return Err(RedisError::Protocol("RESP nesting depth exceeded".into()));
    }
    let line = read_crlf_line(r)?;
    let (prefix, rest) = line
        .split_at_checked(1)
        .ok_or_else(|| RedisError::Protocol("empty RESP frame".into()))?;
    match prefix.as_bytes()[0] {
        b'+' => Ok(RespValue::SimpleString(rest.to_owned())),
        b'-' => Ok(RespValue::Error(rest.to_owned())),
        b':' => rest
            .parse::<i64>()
            .map(RespValue::Integer)
            .map_err(|_| RedisError::Protocol(format!("invalid RESP integer `{rest}`"))),
        b'_' => Ok(RespValue::Null),
        b'#' => match rest {
            "t" => Ok(RespValue::Bool(true)),
            "f" => Ok(RespValue::Bool(false)),
            _ => Err(RedisError::Protocol(format!("invalid RESP3 bool `{rest}`"))),
        },
        b',' => {
            let f = match rest {
                "inf" => f64::INFINITY,
                "-inf" => f64::NEG_INFINITY,
                "nan" => f64::NAN,
                other => other
                    .parse::<f64>()
                    .map_err(|_| RedisError::Protocol(format!("invalid RESP3 double `{other}`")))?,
            };
            Ok(RespValue::Double(f))
        }
        b'$' => {
            let len = rest
                .parse::<isize>()
                .map_err(|_| RedisError::Protocol(format!("invalid RESP bulk len `{rest}`")))?;
            if len == -1 {
                return Ok(RespValue::Null);
            }
            if len < 0 || (len as usize) > MAX_RESP_BULK {
                return Err(RedisError::Protocol(format!("RESP bulk len out of bounds: {len}")));
            }
            let n = len as usize;
            let mut buf = vec![0u8; n];
            r.read_exact(&mut buf).map_err(map_redis_io)?;
            let mut crlf = [0u8; 2];
            r.read_exact(&mut crlf).map_err(map_redis_io)?;
            if crlf != *b"\r\n" {
                return Err(RedisError::Protocol("RESP bulk payload missing CRLF".into()));
            }
            Ok(RespValue::Bulk(buf))
        }
        b'*' | b'~' => {
            let count = rest
                .parse::<isize>()
                .map_err(|_| RedisError::Protocol(format!("invalid RESP array len `{rest}`")))?;
            if count == -1 {
                return Ok(RespValue::Null);
            }
            if count < 0 || (count as usize) > MAX_RESP_ELEMS {
                return Err(RedisError::Protocol(format!("RESP array len out of bounds: {count}")));
            }
            let mut items = Vec::with_capacity((count as usize).min(1024));
            for _ in 0..count {
                items.push(read_resp_value_inner(r, depth + 1)?);
            }
            Ok(RespValue::Array(items))
        }
        b'%' => {
            let pairs = rest
                .parse::<usize>()
                .map_err(|_| RedisError::Protocol(format!("invalid RESP3 map len `{rest}`")))?;
            if pairs > MAX_RESP_ELEMS {
                return Err(RedisError::Protocol(format!("RESP3 map len out of bounds: {pairs}")));
            }
            let mut items = Vec::with_capacity(pairs.min(1024));
            for _ in 0..pairs {
                let k = read_resp_value_inner(r, depth + 1)?;
                let v = read_resp_value_inner(r, depth + 1)?;
                items.push((k, v));
            }
            Ok(RespValue::Map(items))
        }
        other => Err(RedisError::Protocol(format!("unknown RESP prefix byte 0x{other:02x}"))),
    }
}

fn map_redis_io(e: std::io::Error) -> RedisError {
    if matches!(
        e.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        RedisError::Timeout(e.to_string())
    } else {
        RedisError::Io(e.to_string())
    }
}

/// Pure safe-Rust Redis RESP2/RESP3 client generic over any `Read + Write` stream.
pub struct RedisClient<S: Read + Write = TcpStream> {
    reader: BufReader<S>,
    in_multi: bool,
    broken: bool,
}

impl RedisClient<TcpStream> {
    /// Connects to a Redis server over TCP with optional read/write timeout.
    pub fn connect(addr: impl ToSocketAddrs, timeout: Option<Duration>) -> Result<Self, RedisError> {
        let tcp = TcpStream::connect(addr).map_err(map_redis_io)?;
        tcp.set_read_timeout(timeout).map_err(map_redis_io)?;
        tcp.set_write_timeout(timeout).map_err(map_redis_io)?;
        Ok(Self::from_stream(tcp))
    }
}

impl<S: Read + Write> RedisClient<S> {
    /// Wraps any connected `Read + Write` stream.
    pub fn from_stream(stream: S) -> Self {
        Self {
            reader: BufReader::new(stream),
            in_multi: false,
            broken: false,
        }
    }

    /// Returns whether an I/O or protocol error invalidated this connection.
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// Returns whether `MULTI` is currently open on this connection.
    pub fn in_multi(&self) -> bool {
        self.in_multi
    }

    /// Sends one command and reads its reply (returning [`RedisError::Server`] on `-ERR`).
    pub fn command(&mut self, args: &[&[u8]]) -> Result<RespValue, RedisError> {
        let is_exec = args
            .first()
            .is_some_and(|c| c.eq_ignore_ascii_case(b"EXEC"));
        let wire = encode_resp_command(args);
        if let Err(e) = self.reader.get_mut().write_all(&wire) {
            self.broken = true;
            // If bytes of EXEC may have been flushed before failure, treat outcome as uncertain.
            if is_exec {
                return Err(RedisError::CommitUncertain(format!("write failed during EXEC: {e}")));
            }
            return Err(map_redis_io(e));
        }
        if let Err(e) = self.reader.get_mut().flush() {
            self.broken = true;
            if is_exec {
                return Err(RedisError::CommitUncertain(format!("flush failed during EXEC: {e}")));
            }
            return Err(map_redis_io(e));
        }
        let reply = match read_resp_value(&mut self.reader) {
            Ok(v) => v,
            Err(e) => {
                self.broken = true;
                if is_exec {
                    return Err(RedisError::CommitUncertain(format!("reply lost after EXEC sent: {e}")));
                }
                return Err(e);
            }
        };
        if let RespValue::Error(msg) = reply {
            return Err(RedisError::Server(msg));
        }
        Ok(reply)
    }

    /// Authenticates via `AUTH [user] password`.
    pub fn auth(&mut self, user: Option<&str>, password: &str) -> Result<(), RedisError> {
        let res = match user {
            Some(u) => self.command(&[b"AUTH", u.as_bytes(), password.as_bytes()])?,
            None => self.command(&[b"AUTH", password.as_bytes()])?,
        };
        if res.as_str() == Some("OK") {
            Ok(())
        } else {
            Err(RedisError::Protocol(format!("unexpected AUTH reply: {res:?}")))
        }
    }

    /// Upgrades connection to RESP3 via `HELLO 3`.
    pub fn hello_v3(&mut self) -> Result<RespValue, RedisError> {
        self.command(&[b"HELLO", b"3"])
    }

    /// Executes `PING`.
    pub fn ping(&mut self) -> Result<String, RedisError> {
        match self.command(&[b"PING"])? {
            RespValue::SimpleString(s) => Ok(s),
            RespValue::Bulk(b) => String::from_utf8(b)
                .map_err(|_| RedisError::Protocol("non-UTF-8 PING".into())),
            other => Err(RedisError::Protocol(format!("unexpected PING reply: {other:?}"))),
        }
    }

    /// Executes `GET key`.
    pub fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, RedisError> {
        match self.command(&[b"GET", key])? {
            RespValue::Null => Ok(None),
            RespValue::Bulk(b) => Ok(Some(b)),
            other => Err(RedisError::Protocol(format!("unexpected GET reply: {other:?}"))),
        }
    }

    /// Executes `SET key value [EX ttl_s]`.
    pub fn set(&mut self, key: &[u8], value: &[u8], ttl_secs: Option<u64>) -> Result<(), RedisError> {
        let ttl_buf;
        let reply = if let Some(s) = ttl_secs {
            ttl_buf = s.to_string();
            self.command(&[b"SET", key, value, b"EX", ttl_buf.as_bytes()])?
        } else {
            self.command(&[b"SET", key, value])?
        };
        if matches!(&reply, RespValue::SimpleString(s) if s == "OK") {
            Ok(())
        } else {
            Err(RedisError::Protocol(format!("unexpected SET reply: {reply:?}")))
        }
    }

    /// Executes `DEL key`.
    pub fn del(&mut self, key: &[u8]) -> Result<i64, RedisError> {
        match self.command(&[b"DEL", key])? {
            RespValue::Integer(n) => Ok(n),
            other => Err(RedisError::Protocol(format!("unexpected DEL reply: {other:?}"))),
        }
    }

    /// Starts a `MULTI` block.
    pub fn multi(&mut self) -> Result<(), RedisError> {
        let _ = self.command(&[b"MULTI"])?;
        self.in_multi = true;
        Ok(())
    }

    /// Executes queued `MULTI` commands via `EXEC`, returning `None` if a `WATCH`ed key changed.
    pub fn exec(&mut self) -> Result<Option<Vec<RespValue>>, RedisError> {
        let reply = self.command(&[b"EXEC"]);
        match reply {
            Ok(RespValue::Null) => {
                self.in_multi = false;
                Ok(None)
            }
            Ok(RespValue::Array(items)) => {
                self.in_multi = false;
                Ok(Some(items))
            }
            Ok(other) => {
                if self.broken {
                    self.in_multi = false;
                }
                Err(RedisError::Protocol(format!("unexpected EXEC reply: {other:?}")))
            }
            Err(e) => {
                if self.broken {
                    self.in_multi = false;
                }
                Err(e)
            }
        }
    }

    /// Aborts a `MULTI` block via `DISCARD`.
    pub fn discard(&mut self) -> Result<(), RedisError> {
        let res = self.command(&[b"DISCARD"]);
        if res.is_ok() || self.broken {
            self.in_multi = false;
        }
        res.map(|_| ())
    }

    /// Starts a scoped `MULTI`/`EXEC` transaction that sends `DISCARD` automatically on drop.
    pub fn begin_tx(&mut self) -> Result<RedisTx<'_, S>, RedisError> {
        self.multi()?;
        Ok(RedisTx {
            client: self,
            finished: false,
        })
    }

    /// Sends a pipelined batch of commands and reads all replies in order.
    pub fn pipeline(&mut self, cmds: &[Vec<Vec<u8>>]) -> Result<Vec<RespValue>, RedisError> {
        let mut wire = Vec::new();
        for cmd in cmds {
            let refs: Vec<&[u8]> = cmd.iter().map(Vec::as_slice).collect();
            wire.extend_from_slice(&encode_resp_command(&refs));
        }
        if let Err(e) = self.reader.get_mut().write_all(&wire) {
            self.broken = true;
            return Err(map_redis_io(e));
        }
        if let Err(e) = self.reader.get_mut().flush() {
            self.broken = true;
            return Err(map_redis_io(e));
        }
        let mut out = Vec::with_capacity(cmds.len());
        for _ in 0..cmds.len() {
            match read_resp_value(&mut self.reader) {
                Ok(v) => out.push(v),
                Err(e) => {
                    self.broken = true;
                    return Err(e);
                }
            }
        }
        Ok(out)
    }

    /// Streams keys matching `pattern` using `SCAN` batches, honoring `cancel`.
    pub fn scan_stream<'a>(
        &'a mut self,
        pattern: &str,
        count: u32,
        cancel: CancelToken,
    ) -> RedisScanCursor<'a, S> {
        RedisScanCursor {
            client: self,
            pattern: pattern.to_owned(),
            count: count.max(1),
            cursor: "0".to_owned(),
            buf: std::collections::VecDeque::new(),
            done: false,
            closed: false,
            cancel,
        }
    }

    /// Appends a message to a Redis Stream (`XADD key * field val ...`).
    pub fn xadd(&mut self, stream: &[u8], field: &[u8], payload: &[u8]) -> Result<String, RedisError> {
        match self.command(&[b"XADD", stream, b"*", field, payload])? {
            RespValue::Bulk(b) => String::from_utf8(b)
                .map_err(|_| RedisError::Protocol("non-UTF-8 XADD id".into())),
            other => Err(RedisError::Protocol(format!("unexpected XADD reply: {other:?}"))),
        }
    }

    /// Sends `QUIT` cleanly.
    pub fn close(mut self) {
        let _ = self.reader.get_mut().write_all(&encode_resp_command(&[b"QUIT"]));
    }
}

/// Scoped Redis `MULTI`/`EXEC` transaction handle (sends `DISCARD` on drop if unfinished).
pub struct RedisTx<'a, S: Read + Write> {
    client: &'a mut RedisClient<S>,
    finished: bool,
}

impl<S: Read + Write> RedisTx<'_, S> {
    /// Queues a command inside the open `MULTI` block.
    pub fn queue(&mut self, args: &[&[u8]]) -> Result<(), RedisError> {
        let reply = self.client.command(args)?;
        if reply.as_str() == Some("QUEUED") {
            Ok(())
        } else {
            Err(RedisError::Protocol(format!("expected QUEUED inside MULTI, got {reply:?}")))
        }
    }

    /// Commits via `EXEC`.
    pub fn commit(mut self) -> Result<Option<Vec<RespValue>>, RedisError> {
        self.finished = true;
        self.client.exec()
    }

    /// Aborts via `DISCARD`.
    pub fn discard(mut self) -> Result<(), RedisError> {
        self.finished = true;
        self.client.discard()
    }
}

impl<S: Read + Write> Drop for RedisTx<'_, S> {
    fn drop(&mut self) {
        if !self.finished && !self.client.is_broken() && self.client.in_multi() {
            let _ = self.client.discard();
        }
    }
}

/// Streaming `SCAN` cursor honoring [`CancelToken`].
pub struct RedisScanCursor<'a, S: Read + Write> {
    client: &'a mut RedisClient<S>,
    pattern: String,
    count: u32,
    cursor: String,
    buf: std::collections::VecDeque<Vec<u8>>,
    done: bool,
    closed: bool,
    cancel: CancelToken,
}

impl<S: Read + Write> RedisScanCursor<'_, S> {
    /// Yields the next matching key, fetching the next `SCAN` page on demand.
    pub fn next_key(&mut self) -> Result<Option<Vec<u8>>, RedisError> {
        if self.closed {
            return Err(RedisError::Protocol("scan cursor closed".into()));
        }
        loop {
            if self.cancel.is_cancelled() {
                self.closed = true;
                return Err(RedisError::Cancelled("SCAN stream cancelled".into()));
            }
            if let Some(k) = self.buf.pop_front() {
                return Ok(Some(k));
            }
            if self.done {
                return Ok(None);
            }
            let count_s = self.count.to_string();
            let reply = self.client.command(&[
                b"SCAN",
                self.cursor.as_bytes(),
                b"MATCH",
                self.pattern.as_bytes(),
                b"COUNT",
                count_s.as_bytes(),
            ])?;
            let RespValue::Array(mut parts) = reply else {
                return Err(RedisError::Protocol("SCAN reply must be 2-element array".into()));
            };
            if parts.len() != 2 {
                return Err(RedisError::Protocol("SCAN reply arity != 2".into()));
            }
            let keys = parts.pop().ok_or_else(|| RedisError::Protocol("missing keys".into()))?;
            let next_cur = parts.pop().ok_or_else(|| RedisError::Protocol("missing cursor".into()))?;
            self.cursor = next_cur
                .as_str()
                .ok_or_else(|| RedisError::Protocol("non-string SCAN cursor".into()))?
                .to_owned();
            if self.cursor == "0" {
                self.done = true;
            }
            let RespValue::Array(items) = keys else {
                return Err(RedisError::Protocol("SCAN keys element must be array".into()));
            };
            for item in items {
                match item {
                    RespValue::Bulk(b) => self.buf.push_back(b),
                    RespValue::SimpleString(s) => self.buf.push_back(s.into_bytes()),
                    other => {
                        return Err(RedisError::Protocol(format!("unexpected SCAN key {other:?}")));
                    }
                }
            }
        }
    }

    /// Cancels further `SCAN` calls.
    pub fn cancel(&mut self) {
        self.cancel.cancel();
    }

    /// Closes the cursor.
    pub fn close(&mut self) {
        self.closed = true;
        self.buf.clear();
    }
}

struct RedisPoolInner {
    idle: Vec<RedisClient<TcpStream>>,
    total_live: usize,
}

/// Bounded Redis connection pool with `PING` health checks, `DISCARD` cleanup, and eviction.
pub struct RedisPool {
    addr: String,
    password: Option<String>,
    io_timeout: Option<Duration>,
    max_size: usize,
    state: Arc<(Mutex<RedisPoolInner>, Condvar)>,
}

impl RedisPool {
    /// Creates a bounded Redis pool capped at `max_size`.
    pub fn new(
        addr: impl Into<String>,
        password: Option<String>,
        io_timeout: Option<Duration>,
        max_size: usize,
    ) -> Result<Self, RedisError> {
        if max_size == 0 {
            return Err(RedisError::Protocol("RedisPool max_size must be >= 1".into()));
        }
        Ok(Self {
            addr: addr.into(),
            password,
            io_timeout,
            max_size,
            state: Arc::new((
                Mutex::new(RedisPoolInner {
                    idle: Vec::new(),
                    total_live: 0,
                }),
                Condvar::new(),
            )),
        })
    }

    /// Acquires a healthy connection within `timeout`.
    pub fn acquire(&self, timeout: Duration) -> Result<RedisPooledConn<'_>, RedisError> {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let (maybe_conn, should_create) = {
                let (mu, cv) = &*self.state;
                let mut guard = mu
                    .lock()
                    .map_err(|_| RedisError::Protocol("redis pool mutex poisoned".into()))?;
                if let Some(c) = guard.idle.pop() {
                    (Some(c), false)
                } else if guard.total_live < self.max_size {
                    guard.total_live += 1;
                    (None, true)
                } else if let Some(dl) = deadline {
                    let now = Instant::now();
                    if now >= dl {
                        return Err(RedisError::Timeout("redis pool checkout timed out".into()));
                    }
                    let _ = cv.wait_timeout(guard, dl - now);
                    continue;
                } else {
                    drop(cv.wait(guard));
                    continue;
                }
            };
            if let Some(mut c) = maybe_conn {
                if !c.is_broken() && c.ping().is_ok() {
                    return Ok(RedisPooledConn {
                        pool: self,
                        conn: Some(c),
                    });
                }
                c.close();
                self.decrement_live();
                continue;
            }
            if should_create {
                let mut c = match RedisClient::connect(&self.addr, self.io_timeout) {
                    Ok(c) => c,
                    Err(e) => {
                        self.decrement_live();
                        return Err(e);
                    }
                };
                if let Some(pw) = &self.password {
                    if let Err(e) = c.auth(None, pw) {
                        c.close();
                        self.decrement_live();
                        return Err(e);
                    }
                }
                return Ok(RedisPooledConn {
                    pool: self,
                    conn: Some(c),
                });
            }
        }
    }

    /// Returns `(idle, total_live)`.
    pub fn counts(&self) -> (usize, usize) {
        let (mu, _) = &*self.state;
        let g = mu.lock().unwrap_or_else(|p| p.into_inner());
        (g.idle.len(), g.total_live)
    }

    fn decrement_live(&self) {
        let (mu, cv) = &*self.state;
        let mut g = mu.lock().unwrap_or_else(|p| p.into_inner());
        g.total_live = g.total_live.saturating_sub(1);
        cv.notify_one();
    }

    fn return_conn(&self, mut conn: RedisClient<TcpStream>) {
        if !conn.is_broken() && conn.in_multi() && conn.discard().is_err() {
            conn.broken = true;
        }
        if conn.is_broken() {
            conn.close();
            self.decrement_live();
            return;
        }
        let (mu, cv) = &*self.state;
        let mut g = mu.lock().unwrap_or_else(|p| p.into_inner());
        g.idle.push(conn);
        cv.notify_one();
    }
}

/// Pooled Redis lease returned by [`RedisPool::acquire`].
pub struct RedisPooledConn<'a> {
    pool: &'a RedisPool,
    conn: Option<RedisClient<TcpStream>>,
}

impl std::ops::Deref for RedisPooledConn<'_> {
    type Target = RedisClient<TcpStream>;
    fn deref(&self) -> &Self::Target {
        self.conn.as_ref().expect("live redis conn")
    }
}

impl std::ops::DerefMut for RedisPooledConn<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.conn.as_mut().expect("live redis conn")
    }
}

impl Drop for RedisPooledConn<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.pool.return_conn(conn);
        }
    }
}

/// [`DbProvider`] adapter exposing Redis commands and `SCAN` streaming through the common interface.
pub struct RedisProvider<S: Read + Write = TcpStream> {
    client: RedisClient<S>,
}

impl<S: Read + Write> RedisProvider<S> {
    /// Wraps a connected [`RedisClient`].
    pub fn new(client: RedisClient<S>) -> Self {
        Self { client }
    }

    /// Mutable access to the underlying client.
    pub fn client_mut(&mut self) -> &mut RedisClient<S> {
        &mut self.client
    }
}

struct RedisScanDbCursor<'a, S: Read + Write> {
    inner: RedisScanCursor<'a, S>,
    columns: Vec<String>,
}

impl<S: Read + Write> DbCursor for RedisScanDbCursor<'_, S> {
    fn columns(&self) -> &[String] {
        &self.columns
    }

    fn next_row(&mut self) -> Result<Option<DbRow>, DbErr> {
        Ok(self.inner.next_key().map_err(DbErr::from)?.map(|k| DbRow {
            columns: self.columns.clone(),
            values: vec![DbValue::Text(String::from_utf8_lossy(&k).into_owned())],
        }))
    }

    fn cancel(&mut self) {
        self.inner.cancel();
    }

    fn close(&mut self) {
        self.inner.close();
    }
}

fn split_redis_cmd<'a>(sql: &'a str, params: &'a [DbValue]) -> Vec<Vec<u8>> {
    let mut parts: Vec<Vec<u8>> = sql
        .split_whitespace()
        .map(|tok| tok.as_bytes().to_vec())
        .collect();
    for p in params {
        match p {
            DbValue::Null => parts.push(Vec::new()),
            DbValue::Bool(b) => parts.push(if *b { b"1".to_vec() } else { b"0".to_vec() }),
            DbValue::I64(i) => parts.push(i.to_string().into_bytes()),
            DbValue::F64(f) => parts.push(f.to_string().into_bytes()),
            DbValue::Text(s) => parts.push(s.as_bytes().to_vec()),
            DbValue::Bytes(b) => parts.push(b.clone()),
        }
    }
    parts
}

impl<S: Read + Write> DbProvider for RedisProvider<S> {
    fn dialect(&self) -> DbDialect {
        DbDialect::Redis
    }

    fn exec(&mut self, sql: &str, params: &[DbValue]) -> Result<u64, DbErr> {
        let owned = split_redis_cmd(sql, params);
        let refs: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
        match self.client.command(&refs).map_err(DbErr::from)? {
            RespValue::Integer(n) => Ok(n.max(0) as u64),
            _ => Ok(1),
        }
    }

    fn query(&mut self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, DbErr> {
        let owned = split_redis_cmd(sql, params);
        let refs: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
        match self.client.command(&refs).map_err(DbErr::from)? {
            RespValue::Array(items) => Ok(items
                .into_iter()
                .map(|v| DbRow {
                    columns: vec!["value".into()],
                    values: vec![v.to_db_value()],
                })
                .collect()),
            other => Ok(vec![DbRow {
                columns: vec!["value".into()],
                values: vec![other.to_db_value()],
            }]),
        }
    }

    fn query_stream<'a>(
        &'a mut self,
        sql: &str,
        _params: &[DbValue],
        batch_size: u32,
        cancel: CancelToken,
    ) -> Result<Box<dyn DbCursor + 'a>, DbErr> {
        let pattern = sql.trim();
        let cur = self.client.scan_stream(
            if pattern.is_empty() { "*" } else { pattern },
            batch_size,
            cancel,
        );
        Ok(Box::new(RedisScanDbCursor {
            inner: cur,
            columns: vec!["key".into()],
        }))
    }

    fn bulk_load(
        &mut self,
        prefix: &str,
        columns: &[&str],
        rows: &[Vec<DbValue>],
    ) -> Result<u64, DbErr> {
        if rows.is_empty() {
            return Ok(0);
        }
        let mut cmds = Vec::with_capacity(rows.len());
        for (idx, row) in rows.iter().enumerate() {
            let key = format!("{prefix}:{idx}");
            let mut args = vec![b"HSET".to_vec(), key.into_bytes()];
            for (c, v) in columns.iter().zip(row.iter()) {
                args.push(c.as_bytes().to_vec());
                let vb = match v {
                    DbValue::Null => Vec::new(),
                    DbValue::Bool(b) => if *b { b"1".to_vec() } else { b"0".to_vec() },
                    DbValue::I64(i) => i.to_string().into_bytes(),
                    DbValue::F64(f) => f.to_string().into_bytes(),
                    DbValue::Text(s) => s.as_bytes().to_vec(),
                    DbValue::Bytes(b) => b.clone(),
                };
                args.push(vb);
            }
            cmds.push(args);
        }
        let replies = self.client.pipeline(&cmds).map_err(DbErr::from)?;
        if replies.len() != cmds.len() {
            return Err(DbErr::new(
                DbErrorCode::InvalidSql,
                format!(
                    "Redis bulk_load reply count mismatch: expected {}, got {}",
                    cmds.len(),
                    replies.len()
                ),
            ));
        }
        for (idx, reply) in replies.iter().enumerate() {
            if let RespValue::Error(msg) = reply {
                return Err(DbErr::new(
                    DbErrorCode::Other,
                    format!("Redis bulk_load command #{idx} failed: {msg}"),
                ));
            }
        }
        Ok(rows.len() as u64)
    }

    fn begin(&mut self) -> Result<(), DbErr> {
        self.client.multi().map_err(DbErr::from)
    }

    fn commit(&mut self) -> Result<(), DbErr> {
        match self.client.exec().map_err(DbErr::from)? {
            Some(_) => Ok(()),
            None => Err(DbErr::new(
                DbErrorCode::Constraint,
                "Redis EXEC aborted by WATCH conflict",
            )),
        }
    }

    fn rollback(&mut self) -> Result<(), DbErr> {
        self.client.discard().map_err(DbErr::from)
    }

    fn schema_version(&mut self) -> Result<u32, DbErr> {
        match self.client.get(b"__slime_schema_version__").map_err(DbErr::from)? {
            Some(b) => String::from_utf8(b)
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or_else(|| DbErr::new(DbErrorCode::SchemaMismatch, "bad schema version")),
            None => Ok(0),
        }
    }

    fn set_schema_version(&mut self, version: u32) -> Result<(), DbErr> {
        let v = version.to_string();
        self.client
            .set(b"__slime_schema_version__", v.as_bytes(), None)
            .map_err(DbErr::from)
    }

    fn inspect_table(&mut self, table: &str) -> Result<StructSchema, DbErr> {
        Ok(StructSchema {
            name: table.to_owned(),
            fields: vec![
                SchemaField {
                    name: "key".into(),
                    ty: FieldType::Text,
                    nullable: false,
                    default_val: None,
                },
                SchemaField {
                    name: "value".into(),
                    ty: FieldType::Bytes,
                    nullable: true,
                    default_val: None,
                },
            ],
        })
    }
}
