"""Raw TCP HTTP/1.1 client for exact byte verification, fragmentation, and aborts."""

import concurrent.futures
import socket
import time
from collections.abc import Callable

from model import wire


class ConnectionClosedBeforeReply(ConnectionError):
    """Peer closed or reset the socket before sending a complete HTTP response."""


def _read_exact(sock: socket.socket, count: int) -> bytes:
    chunks: list[bytes] = []
    remaining = count
    while remaining > 0:
        part = sock.recv(remaining)
        if not part:
            raise ConnectionClosedBeforeReply(f"EOF with {remaining} response bytes remaining")
        chunks.append(part)
        remaining -= len(part)
    return b"".join(chunks)


def read_http_response(sock: socket.socket) -> tuple[int, dict[str, str], bytes]:
    buf = bytearray()
    while b"\r\n\r\n" not in buf:
        chunk = sock.recv(4096)
        if not chunk:
            raise ConnectionClosedBeforeReply("EOF before response headers")
        buf.extend(chunk)
        if len(buf) > 65536:
            raise ValueError("HTTP response headers exceed 64 KiB")
    header_end = buf.index(b"\r\n\r\n")
    head = bytes(buf[:header_end]).decode("latin-1")
    body_start = bytes(buf[header_end + 4 :])
    lines = head.split("\r\n")
    status_parts = lines[0].split(" ", 2)
    if len(status_parts) < 2 or not status_parts[1].isdigit():
        raise ValueError(f"invalid HTTP status line: {lines[0]!r}")
    status = int(status_parts[1])
    headers: dict[str, str] = {}
    for line in lines[1:]:
        name, sep, value = line.partition(":")
        if sep:
            headers[name.strip().lower()] = value.strip()
    if headers.get("transfer-encoding", "").lower() == "chunked":
        raise ValueError("unexpected Transfer-Encoding: chunked response from Shop server")
    if "content-length" in headers:
        length = int(headers["content-length"])
        if len(body_start) >= length:
            return status, headers, body_start[:length]
        return status, headers, body_start + _read_exact(sock, length - len(body_start))
    chunks = [body_start]
    while True:
        chunk = sock.recv(4096)
        if not chunk:
            break
        chunks.append(chunk)
    return status, headers, b"".join(chunks)


def format_request(
    body: dict | bytes,
    path: str = "/checkout",
    method: str = "POST",
    version: str = "HTTP/1.1",
    headers: dict[str, str] | None = None,
) -> bytes:
    payload = wire(body) if isinstance(body, dict) else body
    hdrs = {
        "Host": "127.0.0.1",
        "Content-Type": "application/json",
        "Content-Length": str(len(payload)),
        "Connection": "close",
    }
    if headers:
        hdrs.update(headers)
    head = f"{method} {path} {version}\r\n" + "".join(f"{k}: {v}\r\n" for k, v in hdrs.items()) + "\r\n"
    return head.encode("ascii") + payload


def send_request(
    port: int,
    body: dict | bytes,
    path: str = "/checkout",
    method: str = "POST",
    headers: dict[str, str] | None = None,
    timeout: float = 6.0,
) -> tuple[int, bytes]:
    raw = format_request(body, path=path, method=method, headers=headers)
    with socket.create_connection(("127.0.0.1", port), timeout=timeout) as sock:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.settimeout(timeout)
        sock.sendall(raw)
        status, _, payload = read_http_response(sock)
        return status, payload


def send_fragmented(
    port: int,
    raw_request: bytes,
    chunk_size: int = 1,
    delay_s: float = 0.0,
    timeout: float = 6.0,
) -> tuple[int, bytes]:
    if chunk_size <= 0:
        raise ValueError("chunk_size must be positive")
    with socket.create_connection(("127.0.0.1", port), timeout=timeout) as sock:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.settimeout(timeout)
        for offset in range(0, len(raw_request), chunk_size):
            sock.sendall(raw_request[offset : offset + chunk_size])
            if delay_s > 0:
                time.sleep(delay_s)
        status, _, payload = read_http_response(sock)
        return status, payload


def send_half_close(
    port: int,
    body: dict | bytes,
    wait_for_barrier: Callable[[], None],
    release_barrier: Callable[[], None],
    timeout: float = 6.0,
) -> tuple[int, bytes]:
    raw = format_request(body, version="HTTP/1.0")
    with socket.create_connection(("127.0.0.1", port), timeout=timeout) as sock:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.settimeout(timeout)
        sock.sendall(raw)
        wait_for_barrier()
        sock.shutdown(socket.SHUT_WR)
        # Allow loopback TCP FIN to reach the server socket before stdin wakes its nonblocking select().
        time.sleep(0.05)
        release_barrier()
        status, _, payload = read_http_response(sock)
        return status, payload


def send_concurrent(
    port: int,
    bodies: list[dict | bytes],
    workers: int = 16,
    timeout: float = 6.0,
) -> list[tuple[int, bytes]]:
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        futures = [pool.submit(send_request, port, body, timeout=timeout) for body in bodies]
        return [future.result() for future in futures]
