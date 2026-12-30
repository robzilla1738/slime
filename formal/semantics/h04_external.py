"""H04 projections at OS boundaries. Keep provider-admission checks separate."""

import re

from h04_model import accept, buffer, eq, matches, text
from h04_protocols import http, transport, websocket
from h04_providers import lifetime, operation


def desktop(source):
    events = re.findall(r"\bw\.(\w+)\(", source)
    if events[-1] != "close":
        raise ValueError("window left open")
    if any(m in events for m in ("clear", "draw_image", "measure_text", "menu_set")) or "a11y_commit(nodes" in source:
        # Neither an unknown name nor a mismatched arity can invoke the host.
        return [("declared", 0), ("supplied", 1), eq("(if (eq declared supplied) 1 0)", 0)]
    # Error branches also release the window. Follow the successful path here.
    trace = ["open", *(event for event in events if event != "close"), "close"]
    steps = lifetime("window", trace)
    steps.extend([("width", 640), ("height", 480),
                  "(assert (lt 0 width))", "(assert (lt 0 height))"])
    protocols = (
        ("begin_frame", "end_frame"), ("push_clip", "pop_clip"),
        ("text_input_start", "text_input_stop"), ("a11y_begin", "a11y_push", "a11y_commit"),
        ("menu_begin", "menu_push", "menu_commit"),
    )
    for protocol in protocols:
        commands = [protocol.index(event) for event in events if event in protocol]
        if commands:
            steps.extend(buffer("commands", commands))
            steps.extend(matches("commands", range(len(commands))))
    if "clipboard_set" in events:
        steps.extend([*buffer("clipboard", text("hi")), *matches("clipboard", [104, 105])])
    if "draw_text" in events or "text_width" in events:
        steps.extend([*buffer("glyphs", text("hi")), eq("(len glyphs)", 2)])
    if "f.close" in source:
        steps.extend(lifetime("file", ["open", *re.findall(r"f\.(read|write)\(", source), "close"]))
        if "f.read" in source:
            steps.extend([*buffer("data"), eq("(len data)", 0)])
        if "f.write" in source:
            steps.extend([*buffer("data", text("x")), eq("(len data)", 1)])
    return steps


def process(method):
    if method == "arg_count":
        return [("argc", 0), "(assert (le 0 argc))"]
    if method == "arg":
        return [*buffer("argument"), "(assert (le (len argument) 1048576))"]
    if method in ("env", "current_dir", "stdin_readline"):
        # The fixture accepts missing optional values.
        return [*buffer("response"), eq("(len response)", 0)]
    if method == "install_shutdown_signals":
        return [*buffer("installed", [0]), "(set! installed 0 1)", eq("(get installed 0)", 1)]
    if method == "shutdown_requested":
        return [("shutdown", "false"), eq("(if shutdown 1 0)", 0)]
    if method == "exit":
        return [("status", 0), eq("status", 0)]
    return None


def host(ty, method, source):
    if ty == "DesktopWindow":
        return desktop(source)
    if ty == "Process":
        return process(method)
    if ty == "Console":
        return [*buffer("stderr", text("ok\n")), *matches("stderr", [111, 107, 10])]
    if ty == "FsMeta":
        return [*lifetime("file", ["open", "write", "close"]),
                *buffer("bytes", text("abc")), eq("(len bytes)", 3),
                *buffer("metadata", [1]), ("first", "(get metadata 0)"), eq("(get metadata 0)", "first")]
    if ty == "SockAddr":
        port = 8080 if method == "loopback" else 80
        return [*buffer("addr", [2130706433, port]), "(assert (lt 0 (get addr 0)))",
                eq("(get addr 1)", port)]
    if ty == "Net":
        if method == "tcp_connect_host":
            return operation(203, source)
        return lifetime("listener", ["open", method, "close"])
    if ty == "DbConn":
        return lifetime("connection", ["open", method, "close"])
    if ty == "Db":
        if method == "canon_json":
            return [*buffer("object", text("{}")), *matches("object", [123, 125])]
        return [*buffer("pending", text("sync")), "(clear! pending)", eq("(len pending)", 0)]
    if ty in ("Http", "HttpReq"):
        return http(method, source)
    if ty.startswith("Ws"):
        return websocket(method)
    if ty.startswith("Tls"):
        return transport(method, source)
    if ty in ("Gpu", "Input"):
        # No provider is present. Barriers require a kernel and input requires a world.
        required = "kernel" if method.endswith("_barrier") else "world" if ty == "Input" else "device"
        return [("available", "(buf)"), (required, 1), eq(f"(if (le {required} (len available)) 1 0)", 0)]
    return None


def external(key, source):
    if key.startswith("library.op."):
        number = int(key.split(".")[-1])
        steps = desktop(source) if 701 <= number <= 725 else operation(number, source)
    else:
        _, _, ty, method, _ = key.split(".")
        steps = host(ty, method, source)
    if not steps:
        return None
    return accept("Finite provider observation or admission condition. Host implementation outside Core.", *steps)
