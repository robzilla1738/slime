"""Finite H04 protocol projections. The provider is a boundary, not a Core primitive."""

import json
import re

from h04_model import buffer, eq, joined, matches, text
from h04_providers import lifetime


def http(method, source):
    if method == "encode_response":
        return [("status", 200), "(assert (le 100 status))", "(assert (lt status 600))",
                *buffer("body", text("ok")), eq("(len body)", 2)]
    raw = re.search(r'Http\.parse_\w+\(("[^"]+")', source)
    message = json.loads(raw[1])
    head, body = message.split("\r\n\r\n", 1)
    start, *entries = head.split("\r\n")
    headers = dict(entry.lower().split(": ", 1) for entry in entries)
    steps = lifetime("message", ["open", method, "close"])
    steps.extend([("offset", len(text(head)) + 4), *buffer("payload", text(body)),
                  eq("(add offset (len payload))", len(text(message))),
                  "(assert (lt 0 offset))", "(assert (le offset 1024))",
                  "(assert (le (len payload) 1024))", f"(assert (le {len(entries)} 16))"])
    if "content-length" in headers:
        steps.append(eq("(len payload)", int(headers["content-length"])))
    if start.startswith("HTTP/"):
        status = int(start.split()[1])
        steps.append(eq(status, 201 if method == "status" else 200))
    else:
        verb, path, version = start.split()
        steps.extend([*buffer("verb", text(verb)), *matches("verb", text("GET")),
                      *buffer("path", text(path)), *matches("path", text("/hi" if method == "path" else "/")),
                      eq(int("host" in headers), 1), eq("(len payload)", 0),
                      eq(int(version == "HTTP/1.1" and headers.get("connection") != "close"), 1),
                      eq(int(headers.get("transfer-encoding") == "chunked"), 0)])
    return steps


def websocket(method):
    if method == "accept_key":
        return [*buffer("encoded", text("dGhlIHNhbXBsZSBub25jZQ==")), eq("(len encoded)", 24)]
    if method in ("server_upgrade", "verify_client_upgrade"):
        return [*buffer("inputdata"), eq("(if (lt 0 (len inputdata)) 1 0)", 0)]
    if method in ("session_open", "close", "close_frame"):
        steps = lifetime("session", ["open", "frame", "close"] if method == "close_frame" else ["open", "close"])
        if method == "close_frame":
            steps.extend([("code", 1000), "(assert (le 1000 code))", "(assert (lt code 5000))"])
        return steps
    # Final unmasked, two-byte text frame.
    steps = [*buffer("wire", ["(add 128 1)", 2, *text("hi")]),
             "(assert (le 128 (get wire 0)))", eq("(sub (get wire 0) 128)", 1),
             eq("(add 2 (get wire 1))", "(len wire)"), "(assert (le (len wire) 64))",
             eq("(get wire 1)", 2)]
    if method != "encode_frame":
        steps.extend(lifetime("frame", ["open", method, "close"]))
    return steps


def transport(method, source):
    """Only version tags, application bytes and successful handle traces."""
    paired = "ok.load()" in source
    steps = lifetime("context", ["open", "accept" if paired else method, "close"])
    if paired:
        steps.extend(lifetime("peer", ["open", "connect", "close"]))
        steps.extend(lifetime("stream", ["open", method, "close"] if method != "close" else ["open", "close"]))
        steps.append(eq(joined(0, 1), 1))
    if method in ("rotate", "epoch"):
        steps.extend([("epoch", 1), "(assert (le 1 epoch))"])
        if method == "rotate":
            steps.append("(assert (lt epoch (add epoch 1)))")
    if method == "version":
        steps.append(eq("(add (mul 3 256) 4)", 772))
    if method == "alpn":
        steps.extend([*buffer("protocol", text("http/1.1")), *matches("protocol", text("http/1.1"))])
    if method in ("read", "write"):
        payload = re.search(r'ts\.write\("([^"]+)"', source)[1]
        steps.extend([*buffer("sent", text(payload)), ("received", "(move sent)"),
                      *matches("received", text("hi" if method == "read" else "ok"))])
    if method == "set_timeout":
        steps.extend([("timeout", 1000), "(assert (lt 0 timeout))"])
    return steps
