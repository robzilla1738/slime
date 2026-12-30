"""Core models of the finite provider traces exercised by H04.

Provider I/O has an external boundary. Model grants, response shape, handle
lifetime, observed bytes and state transitions. No network or filesystem calls
occur here. The actual provider builds and calls belong to H04.
"""

import re

from h04_model import buffer, eq, joined, matches, sequence, text


def access(key, backend):
    """Predict the host admission result independently from the table cells."""
    if key.startswith("library.op."):
        number = int(key.split(".")[-1])
        if number in (408, 409) and backend in ("vm", "wasm"):
            return "refused:E0426"
        if number == 1 or 401 <= number <= 410 or 501 <= number <= 503:
            return "works"
        if number in (713, 717, 721, 722, 723):
            return "refused:E0310"
        if 708 <= number <= 712 and backend == "native":
            return "refused:TRAP_6"
    else:
        _, _, ty, method, _ = key.split(".")
        if ty == "Gpu":
            return "refused:E0331" if method.endswith("_barrier") else "refused:TRAP_14"
        if ty == "Input":
            return "refused:E0315"
        if ty.startswith(("Ws", "Tls")):
            return "works" if backend == "native" else "refused:TRAP_14"
        if ty == "Process" and method == "exit" and backend in ("vm", "jit"):
            return "refused:TRAP_5"
        if ty == "builtin" and method == "dbg" and backend == "wasm":
            return "refused:E_RELEASE_DEV_CAP"
        if ty not in ("FsMeta", "Net", "Db", "DbConn", "Console", "Process", "Http", "HttpReq", "DesktopWindow"):
            return "works"
    return "refused:TRAP_14" if backend == "wasm" else "works"


def lifetime(name, events):
    """At any operation the handle must still be live. Closing consumes it."""
    actions = buffer(name)
    for event in events:
        if event == "open":
            actions.extend([eq(f"(len {name})", 0), f"(push! {name} 1)"])
        else:
            actions.append(eq(f"(len {name})", 1))
            if event == "close":
                actions.append(f"(clear! {name})")
    actions.append(eq(f"(len {name})", 0))
    # The handle is local to its trace. End this lexical scope on close so
    # independent statement/row traces do not accumulate nested source blocks.
    return [sequence(actions[:-1], actions[-1])]


def clock(number):
    if number == 1:
        return [("quarters", 1), eq("(mul quarters 25)", 25)]
    if number == 2:
        return [("start", "(clock)"), ("endtime", "(clock)"), "(assert (le start endtime))"]
    if number == 3:
        return ["(assert (lt 0 (clock)))"]
    duration = {4: 1000000, 5: 0, 6: 1000, 7: 1000000000}[number]
    steps = [("now", "(clock)"), ("deadline", f"(add now {duration})"), "(assert (le now deadline))"]
    if number in (4, 5):
        steps.extend([*buffer("timers", ["deadline"]), "(assert (lt 0 (len timers)))"])
    if number == 5:
        steps.append("(assert (le (get timers 0) now))")
    if number == 7:
        steps.append(eq("(if (le deadline now) 1 0)", 0))
    return steps


def channels(number):
    if number in (501, 502, 503):
        values = [1, 2, 3] if number == 502 else [1, 2]
        return [eq(joined(*values), sum(values))]
    capacity = 0 if number == 410 else (1 if number in (407, 408, 409) else 2)
    steps = [*buffer("fifo"), ("capacity", capacity), eq("(len fifo)", 0)]
    if number == 410:
        steps.extend([eq("(if (lt 0 capacity) 0 5)", 5), ("closed", "true"), "(assert closed)"])
        return steps
    first = {406: 7, 407: 11, 408: 99, 409: 99}.get(number, 42)
    steps.extend(["(assert (lt (len fifo) capacity))", f"(push! fifo {first})"])
    if capacity == 1:
        # The nonblocking or immediate-deadline send returns its original payload.
        second = 22 if number == 407 else 100
        steps.append(eq(f"(if (lt (len fifo) capacity) 0 {second})", second))
    if number in (406, 407):
        steps.append(("closed", "true"))
    steps.extend([eq("(len fifo)", 1), eq("(get fifo 0)", first), "(clear! fifo)", eq("(len fifo)", 0)])
    if number not in (406, 407):
        steps.append(("closed", "true"))
    steps.append("(assert closed)")
    if capacity == 1:
        payload = 33 if number == 407 else 101
        steps.append(eq(f"(if closed {payload} 0)", payload))
    return steps


def files(number):
    if number in (108, 110, 115):
        return [*buffer("dirs", [1, 2] if number == 115 else [1]), "(assert (lt 0 (len dirs)))"]
    if number == 111:
        return [*buffer("directory"), *lifetime("file", ["open", "close"]),
                "(push! directory 1)", eq("(len directory)", 1)]
    if number in (112, 113, 114):
        content = "x" if number == 114 else "hi"
        return [*buffer("paths"), eq("(len paths)", 0), *buffer("temporary", text(content)),
                ("stored", "(move temporary)"), "(push! paths 1)", eq("(len paths)", 1),
                *matches("stored", text(content))]
    events = ["open"]
    if 102 <= number <= 105:
        events.append("write")
    if number == 105:
        events.append("sync")
    steps = lifetime("file", [*events, "close"])
    if number in (102, 103, 104, 105):
        payload = "xy" if number == 103 else "x"
        steps.extend([*buffer("data", text(payload)), eq("(len data)", len(payload))])
        if number == 102:
            steps.extend([*lifetime("reader", ["open", "read", "close"]), eq("(get data 0)", 120)])
    elif number == 106:
        steps.extend([*buffer("name", [97]), "(set! name 0 98)", eq("(get name 0)", 98)])
    elif number == 109:
        steps.extend([*buffer("paths", [1]), "(clear! paths)", eq("(len paths)", 0)])
    return steps


def sockets(number):
    pair = number in range(203, 210)
    events = ["open"]
    if number == 202 or pair:
        events.append("local_addr")
    if pair:
        events.append("accept")
    steps = lifetime("listener", [*events, "close"])
    if number == 202 or pair:
        # An ephemeral port returned by the provider is positive.
        steps.extend([("port", 1), "(assert (lt 0 port))"])
    if pair:
        tx = ["write"] if number in (205, 206, 207) else []
        if number == 208:
            tx.append("shutdown_write")
        rx = {205: ["read"], 207: ["poll_ready"]}.get(number, [])
        steps.extend(lifetime("client", ["open", *tx, "close"]))
        steps.extend(lifetime("server", ["open", *rx, "close"]))
    if number in (205, 206, 207):
        steps.extend([*buffer("stream", text("b")), eq("(len stream)", 1)])
        if number == 205:
            steps.append(eq("(get stream 0)", 98))
        if number == 207:
            steps.append("(assert (lt 0 (len stream)))")
    return steps


def database(number, source):
    # Finite in-memory schema. Numeric REAL values are stored as halves.
    statements = re.findall(r'conn\.prepare\("([^"]+)"\)', source)
    steps = lifetime("connection", ["open", *(["prepare"] * len(statements)), "close"])
    for i, sql in enumerate(statements):
        op = "query" if sql.startswith("SELECT") else "exec"
        steps.extend(lifetime(f"stmt{i}", ["open", op, "close"]))
    if number in (317, 318, 319):
        action = "rollback" if number == 319 else "commit"
        steps.extend(lifetime("transaction", ["open", action, "close"]))
        steps.extend([("commitdata", "false" if action == "rollback" else "true"),
                      eq("(if commitdata 1 0)", int(number != 319))])
    if number in (322, 323):
        steps.extend([("version", 0), "(assert (le 0 version))"])
    if "INSERT" in source:
        steps.extend([*buffer("rows", [1]), eq("(len rows)", 1)])
    if "bind_i64" in source:
        steps.extend([*buffer("fields", [42, 3, 4, 1, 0]), eq("(len fields)", 5)])
    if "rows.free" in source:
        steps.extend(lifetime("result", ["open", "read", "close"]))
    if number == 324:
        selected = re.search(r"SELECT (.+?) FROM sample", source)[1].split(", ")
        indexes = [{"n": 0, "f": 1}[name] for name in selected]
        steps.extend([*buffer("projection", [f"(get fields {i})" for i in indexes]),
                      eq("(len projection)", 2)])
    if number == 326:
        steps.extend([*buffer("columnname", text("n")), eq("(len columnname)", 1)])
    if number == 327:
        steps.extend([*buffer("types", [1, 2]), eq("(len types)", 2)])
    if number == 328:
        steps.append(eq("(get fields 0)", 42))
    if number == 329:
        steps.append(eq("(mul 5 (get fields 1))", 15))
    if number == 330:
        steps.extend([*buffer("payload", text("test")), eq("(len payload)", 4)])
    return steps


def operation(number, source):
    if number < 100:
        return clock(number)
    if 101 <= number <= 115:
        return files(number)
    if 201 <= number <= 210:
        return sockets(number)
    if 301 <= number <= 331:
        return database(number, source)
    if 401 <= number <= 503:
        return channels(number)
    if 601 <= number <= 603:
        return [*buffer("stream"), eq("(len stream)", 0)]
    return None
