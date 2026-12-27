//! Bounded HTTP/1.0+1.1 framing and peer-disconnect check for native Rust Shop.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::raw::{c_int, c_short, c_void};
use std::os::unix::io::AsRawFd;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::db::{checkout, Store};
use crate::json::{decode_checkout, encode_error};

const MAX_HEADER_BYTES: usize = 8192;
const MAX_BODY_BYTES: usize = 4096;
const POLLIN: c_short = 0x0001;
const POLLERR: c_short = 0x0008;
const POLLHUP: c_short = 0x0010;
const MSG_PEEK: c_int = 0x2;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

extern "C" {
    fn poll(fds: *mut PollFd, nfds: usize, timeout: c_int) -> c_int;
    fn recv(fd: c_int, buf: *mut c_void, len: usize, flags: c_int) -> isize;
}

pub fn wait_readable(fd: c_int, timeout_ms: c_int) -> bool {
    let mut pfd = PollFd { fd, events: POLLIN, revents: 0 };
    unsafe { poll(&mut pfd, 1, timeout_ms) > 0 }
}

fn is_disconnected(stream: &TcpStream) -> bool {
    let mut pfd = PollFd {
        fd: stream.as_raw_fd(),
        events: POLLIN,
        revents: 0,
    };
    let rc = unsafe { poll(&mut pfd, 1, 0) };
    if rc <= 0 {
        return false;
    }
    if pfd.revents & (POLLHUP | POLLERR) != 0 {
        return true;
    }
    if pfd.revents & POLLIN != 0 {
        let mut byte = 0u8;
        let n = unsafe { recv(stream.as_raw_fd(), (&mut byte as *mut u8).cast(), 1, MSG_PEEK) };
        if n == 0 {
            return true;
        }
        if n < 0 {
            let err = io::Error::last_os_error().kind();
            return !matches!(err, io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted);
        }
    }
    false
}

pub fn serve_connection(mut stream: TcpStream, store: &Mutex<Store>, stop: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let _ = stream.set_nodelay(true);
    let (method, path, body) = match parse_http(&mut stream, deadline) {
        Ok(parts) => parts,
        Err((code, is_head)) => {
            let _ = write_response(&mut stream, code, &encode_error(code), is_head);
            return;
        }
    };
    let is_head = method == "HEAD";
    if path != "/checkout" {
        let _ = write_response(&mut stream, 404, &encode_error(404), is_head);
        return;
    }
    if method != "POST" {
        let _ = write_response(&mut stream, 405, &encode_error(405), is_head);
        return;
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        let _ = write_response(&mut stream, 400, &encode_error(400), is_head);
        return;
    };
    let Ok(order) = decode_checkout(text) else {
        let _ = write_response(&mut stream, 400, &encode_error(400), is_head);
        return;
    };
    let gate = || {
        if is_disconnected(&stream) {
            Some(499)
        } else if Instant::now() >= deadline {
            Some(504)
        } else {
            None
        }
    };
    let (status, payload) = checkout(store, order, stop, deadline, gate);
    let _ = write_response(&mut stream, status, &payload, is_head);
}

fn parse_http(stream: &mut TcpStream, deadline: Instant) -> Result<(String, String, Vec<u8>), (u16, bool)> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    let header_end = loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err((504, false));
        }
        let _ = stream.set_read_timeout(Some(rem));
        let n = match stream.read(&mut chunk) {
            Ok(0) => return Err((400, false)),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                return Err((504, false));
            }
            Err(_) => return Err((400, false)),
        };
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err((400, false));
        }
    };

    let head = std::str::from_utf8(&buf[..header_end]).map_err(|_| (400, false))?;
    let mut lines = head.split("\r\n");
    let req_line = lines.next().ok_or((400, false))?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next().ok_or((400, false))?;
    let path = parts.next().ok_or((400, false))?;
    let _version = parts.next().ok_or((400, false))?;
    let is_head = method == "HEAD";

    let mut content_length: Option<&str> = None;
    for line in lines {
        let Some((name, val)) = line.split_once(':') else {
            return Err((400, is_head));
        };
        let name = name.trim();
        let val = val.trim();
        if name.eq_ignore_ascii_case("Transfer-Encoding") {
            return Err((400, is_head));
        }
        if name.eq_ignore_ascii_case("Content-Length") {
            if content_length.is_some() {
                return Err((400, is_head));
            }
            content_length = Some(val);
        }
    }

    let raw_len = content_length.unwrap_or("0");
    if raw_len.is_empty() || raw_len.len() > 9 || !raw_len.bytes().all(|b| b.is_ascii_digit()) {
        return Err((400, is_head));
    }
    let body_len = raw_len.parse::<usize>().map_err(|_| (400, is_head))?;
    if body_len > MAX_BODY_BYTES {
        return Err((413, is_head));
    }

    let body_start = header_end + 4;
    let mut body = Vec::with_capacity(body_len);
    let available = buf.len() - body_start;
    body.extend_from_slice(&buf[body_start..body_start + available.min(body_len)]);
    while body.len() < body_len {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err((504, is_head));
        }
        let _ = stream.set_read_timeout(Some(rem));
        let need = (body_len - body.len()).min(chunk.len());
        match stream.read(&mut chunk[..need]) {
            Ok(0) => return Err((400, is_head)),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                return Err((504, is_head));
            }
            Err(_) => return Err((400, is_head)),
        }
    }
    Ok((method.to_string(), path.to_string(), body))
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn write_response(stream: &mut TcpStream, status: u16, payload: &[u8], is_head: bool) -> io::Result<()> {
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        reason(status),
        payload.len()
    );
    stream.write_all(header.as_bytes())?;
    if !is_head {
        stream.write_all(payload)?;
    }
    stream.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        499 => "Client Closed Request",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Error",
    }
}
