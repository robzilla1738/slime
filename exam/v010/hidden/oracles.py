"""Independent Python 3 oracles used to compute the hidden expected outputs.

Each function maps a case dict (stdin/files/env) to the expected output dict.
They are written in Python from the task contract, independently of the
Slime reference answers, and are not staged into implementation workspaces.
"""
import base64
import collections
import math
import re
from urllib.parse import unquote_plus

def lines_of(case):
    return case["stdin"].splitlines()

def _valid_name(n):
    return bool(n) and all(c.isalnum() or c in "._-" for c in n)

def o_T001(case):
    words = re.findall(r"[A-Za-z0-9]+", case["stdin"])
    counts = {}
    for w in words:
        w = w.lower()
        counts[w] = counts.get(w, 0) + 1
    out = []
    for w in sorted(counts):
        out.append(f"{w} {counts[w]}")
    out.append(f"total {len(words)}")
    return "\n".join(out) + "\n"

def o_T002(case):
    lines = [l for l in case["stdin"].splitlines() if l.strip() != ""]
    header = lines[0].split(",")
    cols = [h.strip() for h in header]
    vals = {c: [] for c in cols}
    for line in lines[1:]:
        parts = line.split(",")
        for i, c in enumerate(cols):
            vals[c].append(int(parts[i]))
    out = []
    for c in cols:
        xs = vals[c]
        s = sum(xs)
        n = len(xs)
        # round half away from zero to hundredths
        if s >= 0:
            q = (s * 100 + n // 2) // n
        else:
            q = -((-s * 100 + n // 2) // n)
        sign = "-" if q < 0 else ""
        a = abs(q)
        mean = f"{sign}{a // 100}.{a % 100:02d}"
        out.append(f"{c} sum={s} min={min(xs)} max={max(xs)} mean={mean}")
    return "\n".join(out) + "\n"

def o_T003(case):
    out_lines = []
    idx = 0
    for line in case["stdin"].splitlines():
        fields = []
        cur = []
        i = 0
        in_q = False
        n = len(line)
        while i < n:
            ch = line[i]
            if in_q:
                if ch == '"':
                    if i + 1 < n and line[i + 1] == '"':
                        cur.append('"')
                        i += 2
                        continue
                    in_q = False
                else:
                    cur.append(ch)
            else:
                if ch == '"':
                    in_q = True
                elif ch == ",":
                    fields.append("".join(cur))
                    cur = []
                else:
                    cur.append(ch)
            i += 1
        fields.append("".join(cur))
        idx += 1
        out_lines.append(f"row {idx}: {len(fields)} fields: " + "|".join(fields))
    return "\n".join(out_lines) + ("\n" if out_lines else "")

def o_T004(case):
    s = case["stdin"]
    out = []
    in_str = False
    esc = False
    for ch in s:
        if in_str:
            out.append(ch)
            if esc:
                esc = False
            elif ch == "\\":
                esc = True
            elif ch == '"':
                in_str = False
        else:
            if ch == '"':
                in_str = True
                out.append(ch)
            elif ch in " \t\r\n":
                continue
            else:
                out.append(ch)
    return "".join(out) + "\n"

def o_T005(case):
    data = case["stdin"].encode("utf-8")
    h = 14695981039346656037
    for b in data:
        h ^= b
        h = (h * 1099511628211) & 0xFFFFFFFFFFFFFFFF
    return f"{h:016x} {len(data)}\n"

def o_T006(case):
    import base64
    data = case["stdin"].encode("utf-8")
    return base64.b64encode(data).decode("ascii") + "\n"

def o_T007(case):
    import base64
    raw = case["stdin"].strip()
    try:
        data = base64.b64decode(raw, validate=True)
        return data.decode("utf-8") + "\n"
    except Exception:
        return "ERR\n"

def o_T008(case):
    data = case["stdin"].encode("utf-8")
    out = []
    for off in range(0, len(data), 16):
        chunk = data[off:off + 16]
        hexpart = ""
        for b in chunk:
            hexpart += f"{b:02x} "
        hexpart += "   " * (16 - len(chunk))
        asc = "".join(chr(b) if 32 <= b <= 126 else "." for b in chunk)
        out.append(f"{off:08x}: {hexpart} |{asc}|")
    return ("\n".join(out) + "\n") if out else ""

def o_T009(case):
    lines = case["stdin"].splitlines()
    mode = lines[0].strip() if lines else ""
    data = lines[1] if len(lines) > 1 else ""
    if mode == "E":
        out = []
        i = 0
        while i < len(data):
            j = i
            while j < len(data) and data[j] == data[i]:
                j += 1
            out.append(f"{data[i]}{j - i}")
            i = j
        return "".join(out) + "\n"
    if mode == "D":
        out = []
        i = 0
        while i < len(data):
            ch = data[i]
            i += 1
            start = i
            while i < len(data) and data[i].isdigit():
                i += 1
            if start == i:
                return "ERR\n"
            n = int(data[start:i])
            if n <= 0:
                return "ERR\n"
            out.append(ch * n)
        return "".join(out) + "\n"
    return "ERR\n"

def o_T010(case):
    lines = case["stdin"].splitlines()
    shift = int(lines[0].strip()) if lines else 0
    text = lines[1] if len(lines) > 1 else ""
    out = []
    for ch in text:
        if "a" <= ch <= "z":
            out.append(chr((ord(ch) - 97 + shift) % 26 + 97))
        elif "A" <= ch <= "Z":
            out.append(chr((ord(ch) - 65 + shift) % 26 + 65))
        else:
            out.append(ch)
    return "".join(out) + "\n"

def o_T011(case):
    parts = case["stdin"].strip().split()
    if len(parts) != 2:
        return "ERR\n"
    try:
        a = [int(x) for x in parts[0].split(".")]
        b = [int(x) for x in parts[1].split(".")]
        if len(a) != 3 or len(b) != 3 or any(x < 0 for x in a + b):
            return "ERR\n"
    except Exception:
        return "ERR\n"
    return ("-1" if a < b else ("1" if a > b else "0")) + "\n"

def o_T012(case):
    data = {}
    for line in case["stdin"].splitlines():
        line = line.strip()
        if not line or line.startswith("#") or line == "---":
            continue
        if "=" not in line:
            continue
        k, v = line.split("=", 1)
        data[k.strip()] = v.strip()
    return "".join(f"{k}={data[k]}\n" for k in sorted(data))

def o_T013(case):
    lines = case["stdin"].splitlines()
    pat = lines[0] if lines else ""
    text = lines[1] if len(lines) > 1 else ""
    # standard wildcard match: * any run, ? one char
    i = j = 0
    star = -1
    mark = 0
    while j < len(text):
        if i < len(pat) and (pat[i] == "?" or pat[i] == text[j]):
            i += 1
            j += 1
        elif i < len(pat) and pat[i] == "*":
            star = i
            mark = j
            i += 1
        elif star != -1:
            i = star + 1
            mark += 1
            j = mark
        else:
            return "no\n"
    while i < len(pat) and pat[i] == "*":
        i += 1
    return ("match\n" if i == len(pat) else "no\n")

def o_T014(case):
    lines = case["stdin"].splitlines()
    if "---" in lines:
        sep = lines.index("---")
        a = lines[:sep]
        b = lines[sep + 1:]
    else:
        a = lines
        b = []
    dp = [0] * (len(b) + 1)
    for i in range(len(a)):
        prev_diag = 0
        for j in range(1, len(b) + 1):
            old = dp[j]
            if a[i] == b[j - 1]:
                dp[j] = prev_diag + 1
            elif dp[j - 1] > dp[j]:
                dp[j] = dp[j - 1]
            prev_diag = old
    lcs = dp[len(b)]
    return f"added={len(b) - lcs} removed={len(a) - lcs} common={lcs}\n"

def o_T015(case):
    lines = case["stdin"].splitlines()
    width = int(lines[0].strip()) if lines else 0
    text = lines[1] if len(lines) > 1 else ""
    words = text.split()
    out = []
    cur = ""
    for w in words:
        if not cur:
            cur = w
        elif len(cur) + 1 + len(w) <= width:
            cur += " " + w
        else:
            out.append(cur)
            cur = w
    if cur:
        out.append(cur)
    return ("\n".join(out) + "\n") if out else ""

def o_T016(case):
    out = []
    for ch in case["stdin"]:
        if "a" <= ch <= "z":
            out.append(chr((ord(ch) - 97 + 13) % 26 + 97))
        elif "A" <= ch <= "Z":
            out.append(chr((ord(ch) - 65 + 13) % 26 + 65))
        else:
            out.append(ch)
    return "".join(out)

def o_T017(case):
    rows = [line.split(",") for line in case["stdin"].splitlines() if line != ""]
    if not rows:
        return ""
    ncols = max(len(r) for r in rows)
    rows = [r + [""] * (ncols - len(r)) for r in rows]
    widths = [max(len(r[c]) for r in rows) for c in range(ncols)]
    out = []

    def fmt(r):
        cells = [r[c].ljust(widths[c]) for c in range(ncols)]
        return "| " + " | ".join(cells) + " |"

    out.append(fmt(rows[0]))
    out.append("| " + " | ".join("-" * widths[c] for c in range(ncols)) + " |")
    for r in rows[1:]:
        out.append(fmt(r))
    return "\n".join(out) + "\n"

def o_T018(case):
    lines = [l for l in case["stdin"].splitlines() if l != ""]
    seen = []
    s = set()
    for l in lines:
        if l not in s:
            s.add(l)
            seen.append(l)
    out = list(seen) + [f"unique={len(seen)} total={len(lines)}"]
    return "\n".join(out) + "\n"

def o_T019(case):
    lines = case["stdin"].splitlines()
    sep = lines.index("--") if "--" in lines else len(lines)
    env = {}
    for line in lines[:sep]:
        if "=" in line:
            k, v = line.split("=", 1)
            env[k] = v
    template = "\n".join(lines[sep + 1:]) if sep < len(lines) else ""
    out = []
    i = 0
    while i < len(template):
        if template.startswith("{{", i):
            j = template.find("}}", i + 2)
            if j != -1:
                key = template[i + 2:j]
                out.append(env.get(key, f"<missing:{key}>"))
                i = j + 2
                continue
        out.append(template[i])
        i += 1
    return "".join(out) + "\n"

def o_T020(case):
    lines = case["stdin"].splitlines()
    k = int(lines[0].strip()) if lines else 0
    text = "\n".join(lines[1:])
    words = [w.lower() for w in re.findall(r"[A-Za-z0-9]+", text)]
    counts = {}
    for w in words:
        counts[w] = counts.get(w, 0) + 1
    ranked = sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))
    out = [f"{w} {c}" for w, c in ranked[:max(0, k)]]
    out.append(f"distinct={len(counts)}")
    return "\n".join(out) + "\n"

def o_T021(case):
    path = case["stdin"].strip()
    absolute = path.startswith("/")
    parts = []
    for seg in path.split("/"):
        if seg == "" or seg == ".":
            continue
        if seg == "..":
            if parts and parts[-1] != "..":
                parts.pop()
            elif not absolute:
                parts.append("..")
        else:
            parts.append(seg)
    res = "/".join(parts)
    if absolute:
        res = "/" + res
    if res == "":
        res = "/" if absolute else "."
    return res + "\n"

def o_T022(case):
    parts = case["stdin"].strip().split()
    if len(parts) != 3:
        return "ERR\n"
    try:
        base = int(parts[0])
        outb = int(parts[2])
        if not (2 <= base <= 16 and 2 <= outb <= 16):
            return "ERR\n"
        s = parts[1].lower()
        if not s or any(int(ch, 16) >= base for ch in s):
            return "ERR\n"
        v = int(s, base)
        if v < 0:
            return "ERR\n"
        digits = "0123456789abcdef"
        if v == 0:
            return "0\n"
        out = []
        while v:
            out.append(digits[v % outb])
            v //= outb
        return "".join(reversed(out)) + "\n"
    except Exception:
        return "ERR\n"

def o_T023(case):
    lines = case["stdin"].splitlines()
    w = int(lines[0].strip()) if lines else 0
    if w <= 0:
        return "ERR\n"
    vals = [int(x.strip()) for x in lines[1:] if x.strip() != ""]
    buckets = {}
    for v in vals:
        start = (v // w) * w
        buckets[start] = buckets.get(start, 0) + 1
    out = [f"{k}:{buckets[k]}" for k in sorted(buckets)]
    out.append(f"total={len(vals)}")
    return "\n".join(out) + "\n"

def o_T024(case):
    lines = case["stdin"].splitlines()
    old = lines[0] if lines else ""
    new = lines[1] if len(lines) > 1 else ""
    text = lines[2] if len(lines) > 2 else ""
    if old == "":
        return text + "\n"
    return text.replace(old, new) + "\n"

def o_T025(case):
    tokens = [l for l in case["stdin"].splitlines()]
    kvs = {}
    flags = set()
    shorts = 0
    pos = []
    saw_term = False
    i = 0
    while i < len(tokens):
        tok = tokens[i]
        if tok == "--":
            saw_term = True
            i += 1
            while i < len(tokens):
                pos.append(tokens[i])
                i += 1
            break
        if tok.startswith("--") and "=" in tok[2:]:
            k, v = tok[2:].split("=", 1)
            if k:
                kvs[k] = v
        elif tok.startswith("--") and len(tok) > 2:
            flags.add(tok[2:])
        elif tok.startswith("-") and len(tok) > 1:
            shorts += 1
        else:
            pos.append(tok)
        i += 1
    out = [f"kvs={len(kvs)} flags={len(flags)} short={shorts} pos={len(pos)} term={'yes' if saw_term else 'no'}"]
    for k in sorted(kvs):
        out.append(f"kv {k}={kvs[k]}")
    for f in sorted(flags):
        out.append(f"flag {f}")
    for p in pos:
        out.append(f"pos {p}")
    return "\n".join(out) + "\n"

def o_T026(case):
    raw = case["stdin"]
    if "\r\n\r\n" in raw:
        head, body = raw.split("\r\n\r\n", 1)
    elif "\n\n" in raw:
        head, body = raw.split("\n\n", 1)
    else:
        head, body = raw, ""
    lines = head.replace("\r\n", "\n").split("\n")
    first = lines[0].split(" ")
    if len(first) != 3:
        return "ERR\n"
    method, target, version = first
    if "?" in target:
        path, query = target.split("?", 1)
    else:
        path, query = target, ""
    out = [f"method={method}", f"target={target}", f"path={path}", f"query={query}", f"version={version}"]
    for line in lines[1:]:
        if ":" in line:
            k, v = line.split(":", 1)
            out.append(f"header {k.strip()}={v.strip()}")
    out.append(f"body_len={len(body)}")
    return "\n".join(out) + "\n"

def o_T027(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 3:
        return "no route\n"
    method = lines[0].strip()
    target = lines[1].strip()
    path = target.split("?", 1)[0]
    try:
        n = int(lines[2].strip())
    except Exception:
        return "no route\n"
    routes = lines[3:3 + max(0, n)]
    psegs = [s for s in path.split("/") if s != ""]
    for route in routes:
        parts = route.split()
        if len(parts) != 3:
            continue
        rm, rp, handler = parts
        if rm != method:
            continue
        rsegs = [s for s in rp.split("/") if s != ""]
        if len(rsegs) != len(psegs):
            continue
        params = []
        ok = True
        for rs, ps in zip(rsegs, psegs):
            if rs.startswith(":"):
                params.append((rs[1:], ps))
            elif rs != ps:
                ok = False
                break
        if ok:
            out = [f"route {handler}"] + [f"param {k}={v}" for k, v in params]
            return "\n".join(out) + "\n"
    return "no route\n"

def o_T028(case):
    lines = case["stdin"].splitlines()
    if not lines:
        return "ERR\n"
    parts = lines[0].split()
    cap = int(parts[0]); rate = int(parts[1])
    tokens = cap
    out = []
    for line in lines[1:]:
        p = line.split()
        if not p:
            continue
        if p[0] == "t":
            tokens = min(cap, tokens + int(p[1]) * rate)
        elif p[0] == "r":
            n = int(p[1])
            if tokens >= n:
                tokens -= n
                out.append("allow")
            else:
                out.append("deny")
    out.append(f"tokens={tokens}")
    return "\n".join(out) + "\n"

def o_T029(case):
    out = []
    for line in case["stdin"].splitlines():
        line = line.strip()
        if not line:
            continue
        parts = line.split(" ")
        if len(parts) < 2:
            out.append('{"id":0,"error":"bad request"}')
            continue
        rid = parts[0]
        meth = parts[1]
        if meth == "add":
            if len(parts) != 4:
                out.append(f'{{"id":{rid},"error":"bad args"}}')
            else:
                try:
                    out.append(f'{{"id":{rid},"result":{int(parts[2]) + int(parts[3])}}}')
                except Exception:
                    out.append(f'{{"id":{rid},"error":"bad args"}}')
        elif meth == "echo":
            if len(parts) < 3:
                out.append(f'{{"id":{rid},"error":"bad args"}}')
            else:
                out.append(f'{{"id":{rid},"result":"{parts[2]}"}}')
        else:
            out.append(f'{{"id":{rid},"error":"method not found"}}')
    return ("\n".join(out) + "\n") if out else ""

def o_T030(case):
    path = case["stdin"].strip()
    files = case.get("files") or {}
    if ".." in path.split("/"):
        return "403\n"
    rel = path.lstrip("/")
    if rel == "":
        rel = "index.html"
    if rel not in files:
        return "404\n"
    body = str(files[rel])
    if rel.endswith(".html") or rel.endswith(".htm"):
        ctype = "text/html"
    elif rel.endswith(".css"):
        ctype = "text/css"
    elif rel.endswith(".js"):
        ctype = "application/javascript"
    elif rel.endswith(".txt"):
        ctype = "text/plain"
    else:
        ctype = "application/octet-stream"
    return f"200\nContent-Type: {ctype}\nContent-Length: {len(body.encode())}\n\n{body}\n"

def o_T031(case):
    q = case["stdin"].strip()
    pairs = {}
    if q:
        for part in q.split("&"):
            if not part:
                continue
            if "=" in part:
                k, v = part.split("=", 1)
            else:
                k, v = part, ""
            pairs[unquote_plus(k)] = unquote_plus(v)
    out = [f"{k}={pairs[k]}" for k in sorted(pairs)]
    out.append(f"count={len(pairs)}")
    return "\n".join(out) + "\n"

def o_T032(case):
    parts = []
    for line in case["stdin"].splitlines():
        line = line.strip()
        if not line or "=" not in line:
            continue
        k, v = line.split("=", 1)
        k = k.strip(); v = v.strip()
        if k and all(ch.isalnum() or ch in "_-" for ch in k):
            parts.append(f"{k}={v}")
    return ("Cookie: " + "; ".join(parts) + "\n") if parts else "Cookie:\n"

def o_T033(case):
    lines = case["stdin"].splitlines()
    out_parts = []
    i = 0
    while i < len(lines):
        szline = lines[i].split(";", 1)[0].strip()
        try:
            n = int(szline, 16)
        except Exception:
            return "ERR\n"
        i += 1
        if n == 0:
            break
        if i >= len(lines):
            return "ERR\n"
        data = lines[i]
        if len(data) != n:
            return "ERR\n"
        out_parts.append(data)
        i += 1
    body = "".join(out_parts)
    return body + "\n" + f"bytes={len(body.encode())}\n"

def o_T034(case):
    raw = case["stdin"]
    if "\r\n\r\n" in raw:
        head, body = raw.split("\r\n\r\n", 1)
    elif "\n\n" in raw:
        head, body = raw.split("\n\n", 1)
    else:
        head, body = raw, ""
    lines = head.replace("\r\n", "\n").split("\n")
    if not lines or not lines[0].startswith(("POST ", "PUT ")):
        return "bad request\n"
    cl = None
    for line in lines[1:]:
        if line.lower().startswith("content-length:"):
            try:
                cl = int(line.split(":", 1)[1].strip())
            except Exception:
                return "invalid\n"
    if cl is None:
        return "missing\n"
    if cl < 0:
        return "invalid\n"
    if len(body.encode()) == cl:
        return "complete\n"
    if len(body.encode()) < cl:
        return "incomplete\n"
    return "excess\n"

def o_T035(case):
    line = case["stdin"].strip()
    if line.lower().startswith("authorization:"):
        line = line.split(":", 1)[1].strip()
    if line.lower().startswith("basic "):
        token = line[6:].strip()
    else:
        return "invalid\n"
    try:
        dec = base64.b64decode(token, validate=True).decode("utf-8")
        if ":" not in dec:
            return "invalid\n"
        u, p = dec.split(":", 1)
        return f"user={u} pass={p}\n"
    except Exception:
        return "invalid\n"

def o_T036(case):
    rows = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) >= 4:
            try:
                rows.append((p[0], p[1], int(p[2]), int(p[3])))
            except Exception:
                pass
    if not rows:
        return "total=0 errors=0 median=0\n"
    statuses = {}
    for _, _, st, _ in rows:
        statuses[st] = statuses.get(st, 0) + 1
    durs = sorted(r[3] for r in rows)
    med = durs[(len(durs) - 1) // 2]
    errors = sum(1 for _, _, st, _ in rows if st >= 400)
    out = [f"total={len(rows)} errors={errors} median={med}"]
    for st in sorted(statuses):
        out.append(f"status {st}:{statuses[st]}")
    return "\n".join(out) + "\n"

def o_T037(case):
    active = {}
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if not p:
            continue
        if p[0] == "S" and len(p) >= 3:
            active[p[1]] = int(p[2])
        elif p[0] == "C" and len(p) >= 2:
            active.pop(p[1], None)
        elif p[0] == "D" and len(p) >= 2:
            grace = int(p[1])
            out.append(f"active={len(active)}")
            for k, dur in active.items():
                out.append(f"complete {k}" if dur <= grace else f"cancel {k}")
            active.clear()
    return ("\n".join(out) + "\n") if out else ""

def o_T038(case):
    lines = case["stdin"].splitlines()
    if not lines:
        return "makespan=0\n"
    w = int(lines[0].strip())
    if w <= 0:
        return "makespan=0\n"
    loads = [0] * w
    out = []
    for line in lines[1:]:
        p = line.split()
        if len(p) < 2:
            continue
        jid = p[0]
        dur = int(p[1])
        best = min(range(w), key=lambda i: (loads[i], i))
        start = loads[best]
        end = start + dur
        loads[best] = end
        out.append(f"job {jid} worker={best} start={start} end={end}")
    out.append(f"makespan={max(loads) if loads else 0}")
    return "\n".join(out) + "\n"

def o_T039(case):
    lines = case["stdin"].splitlines()
    keyhex = lines[0].strip() if lines else ""
    payload = lines[1] if len(lines) > 1 else ""
    try:
        key = bytes.fromhex(keyhex)
        if len(key) != 4:
            return "ERR\n"
    except Exception:
        return "ERR\n"
    data = payload.encode()
    masked = bytes(b ^ key[i % 4] for i, b in enumerate(data))
    return masked.hex() + "\n"

def o_T040(case):
    out = []
    for line in case["stdin"].splitlines():
        p = line.split(" ", 1)
        if not p or not p[0]:
            continue
        ev = p[0]
        data = p[1] if len(p) > 1 else ""
        out.append(f"event: {ev}\ndata: {data}\n")
    if not out:
        return ""
    return "\n".join(out) + "\n"

def o_T041(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2:
        return "missing\n"
    want = lines[0].strip().lower()
    try:
        n = int(lines[1].strip())
    except Exception:
        return "missing\n"
    val = None
    for line in lines[2:2 + max(0, n)]:
        if ":" in line:
            k, v = line.split(":", 1)
            if k.strip().lower() == want:
                val = v.strip()
    return (val + "\n") if val is not None else "missing\n"

def o_T042(case):
    lines = case["stdin"].splitlines()
    etag = lines[0].strip() if lines else ""
    inm = lines[1].strip() if len(lines) > 1 else ""
    if inm.lower().startswith("if-none-match:"):
        inm = inm.split(":", 1)[1].strip()
    tags = [t.strip() for t in inm.split(",")] if inm else []
    if "*" in tags or etag in tags:
        return "304\n"
    return "200\n"

def o_T043(case):
    lines = [l.strip() for l in case["stdin"].splitlines() if l.strip()]
    if not lines:
        return "loop\n"
    cur = lines[0]
    edges = {}
    for line in lines[1:]:
        if "->" in line:
            a, b = line.split("->", 1)
            edges[a.strip()] = b.strip()
    seen = set()
    hops = 0
    while cur in edges:
        if cur in seen:
            return f"loop hops={hops}\n"
        seen.add(cur)
        cur = edges[cur]
        hops += 1
        if hops > 1000:
            return "loop\n"
    return f"{cur} hops={hops}\n"

def o_T044(case):
    q = case["stdin"].strip()
    pairs = {}
    for part in q.split("&") if q else []:
        if not part:
            continue
        if "=" in part:
            k, v = part.split("=", 1)
        else:
            k, v = part, ""
        pairs[unquote_plus(k)] = unquote_plus(v)
    out = sorted(f"{k}={pairs[k]}" for k in pairs)
    return ("\n".join(out) + "\n") if out else ""

def o_T045(case):
    lines = case["stdin"].splitlines()
    out = []
    for line in lines:
        if line.startswith(" ") or line.startswith("\t"):
            cont = line.strip()
            if out and cont:
                out[-1] += " " + cont
        else:
            out.append(line.strip())
    return ("\n".join(out) + "\n") if out else ""

def o_T046(case):
    open_ids = set()
    busy = set()
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) < 2:
            continue
        op, cid = p[0], p[1]
        ok = False
        if op == "OPEN":
            if cid not in open_ids:
                open_ids.add(cid); ok = True
        elif op == "ACQUIRE":
            if cid in open_ids and cid not in busy:
                busy.add(cid); ok = True
        elif op == "RELEASE":
            if cid in busy:
                busy.remove(cid); ok = True
        elif op == "CLOSE":
            if cid in open_ids and cid not in busy:
                open_ids.remove(cid); ok = True
        if p[0] in ("OPEN", "ACQUIRE", "RELEASE", "CLOSE"):
            out.append("ok" if ok else "err")
    out.append(f"open={len(open_ids)} busy={len(busy)}")
    return "\n".join(out) + "\n"

def o_T047(case):
    store = {}
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if not p:
            continue
        if p[0] == "SET" and len(p) >= 3:
            store[p[1]] = (p[2], int(p[3]) if len(p) > 3 else 0)
            out.append("ok")
        elif p[0] == "GET" and len(p) >= 2:
            if p[1] in store:
                out.append(store[p[1]][0])
            else:
                out.append("miss")
        elif p[0] == "DEL" and len(p) >= 2:
            if p[1] in store:
                del store[p[1]]; out.append("deleted")
            else:
                out.append("miss")
        elif p[0] == "EXPIRE" and len(p) >= 2:
            t = int(p[1])
            for k in list(store):
                if store[k][1] <= t and store[k][1] > 0:
                    del store[k]
            out.append(f"count={len(store)}")
    return ("\n".join(out) + "\n") if out else ""

def o_T048(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2:
        return "next=\n"
    size = int(lines[0].strip())
    cursor = int(lines[1].strip())
    ids = []
    for line in lines[2:]:
        p = line.strip()
        if p:
            ids.append(int(p))
    ids = sorted(set(ids))
    page = [i for i in ids if i > cursor][:max(0, size)]
    out = [str(i) for i in page]
    out.append(f"next={page[-1] if page else cursor}")
    return "\n".join(out) + "\n"

def o_T049(case):
    services = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) >= 3:
            try:
                lat = int(p[2])
                if lat >= 0:
                    services.append((p[0], p[1].lower(), lat))
            except Exception:
                pass
    if not services:
        return "status=healthy up=0 down=0 slowest=none failing=\n"
    up = sum(1 for _, st, _ in services if st == "up")
    down = len(services) - up
    slow = min(services, key=lambda r: (-r[2], r[0]))
    failing = ",".join(s[0] for s in services if s[1] != "up")
    status = "healthy" if down == 0 else "degraded"
    return f"status={status} up={up} down={down} slowest={slow[0]}:{slow[2]} failing={failing}\n"

def o_T050(case):
    payload = case["stdin"].rstrip("\n")
    return f"echo={payload}\n"

def o_T051(case):
    rows = case["stdin"].splitlines()
    if len(rows) != 3 or any(len(r) != 3 for r in rows):
        return "invalid\n"
    board = [list(r) for r in rows]
    flat = "".join(rows)
    if any(c not in "XO." for c in flat):
        return "invalid\n"
    x, o = flat.count("X"), flat.count("O")
    if not (x == o or x == o + 1):
        return "invalid\n"
    def win(c):
        lines = [board[r] for r in range(3)] + [[board[r][c2] for r in range(3)] for c2 in range(3)]
        lines += [[board[i][i] for i in range(3)], [board[i][2-i] for i in range(3)]]
        return any(all(v == c for v in ln) for ln in lines)
    wx, wo = win("X"), win("O")
    if wx and wo:
        return "invalid\n"
    if wx:
        return "X\n" if x == o + 1 else "invalid\n"
    if wo:
        return "O\n" if x == o else "invalid\n"
    return ("draw\n" if x + o == 9 else "none\n")

def o_T052(case):
    lines = case["stdin"].splitlines()
    if not lines:
        return ""
    r, c = map(int, lines[0].split())
    g = [list(lines[1+i].ljust(c, ".")) for i in range(r)]
    out = []
    for i in range(r):
        row = []
        for j in range(c):
            n = 0
            for di in (-1, 0, 1):
                for dj in (-1, 0, 1):
                    if di == 0 and dj == 0:
                        continue
                    ni, nj = i + di, j + dj
                    if 0 <= ni < r and 0 <= nj < c and g[ni][nj] == "#":
                        n += 1
            alive = g[i][j] == "#"
            row.append("#" if (alive and n in (2, 3)) or (not alive and n == 3) else ".")
        out.append("".join(row))
    return "\n".join(out) + "\n"

def o_T053(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 5:
        return "ERR\n"
    rows = [[int(x) for x in lines[i].split()] for i in range(4)]
    d = lines[4].strip().upper()
    def slide(row):
        vals = [v for v in row if v != 0]
        out = []
        i = 0
        while i < len(vals):
            if i + 1 < len(vals) and vals[i] == vals[i+1]:
                out.append(vals[i] * 2)
                i += 2
            else:
                out.append(vals[i])
                i += 1
        out += [0] * (4 - len(out))
        return out
    if d == "L":
        res = [slide(r) for r in rows]
    elif d == "R":
        res = [list(reversed(slide(list(reversed(r))))) for r in rows]
    elif d == "U":
        cols = [[rows[r][c] for r in range(4)] for c in range(4)]
        cols = [slide(c) for c in cols]
        res = [[cols[c][r] for c in range(4)] for r in range(4)]
    elif d == "D":
        cols = [[rows[r][c] for r in range(4)] for c in range(4)]
        cols = [list(reversed(slide(list(reversed(c))))) for c in cols]
        res = [[cols[c][r] for c in range(4)] for r in range(4)]
    else:
        return "ERR\n"
    return "\n".join(" ".join(str(x) for x in r) for r in res) + "\n"

def o_T054(case):
    lines = case["stdin"].splitlines()
    if not lines:
        return "ERR\n"
    r, c = map(int, lines[0].split())
    grid = [list(lines[1+i].ljust(c, ".")) for i in range(r)]
    cmds = lines[1 + r].strip() if len(lines) > 1 + r else ""
    sr = sc = -1
    food = set()
    for i in range(r):
        for j in range(c):
            if grid[i][j] == "S":
                sr, sc = i, j
            elif grid[i][j] == "F":
                food.add((i, j))
    if sr < 0:
        return "ERR\n"
    snake = [(sr, sc)]
    score = 0
    dirs = {"U": (-1, 0), "D": (1, 0), "L": (0, -1), "R": (0, 1)}
    for step, ch in enumerate(cmds, 1):
        if ch not in dirs:
            return f"ERR step={step}\n"
        dr, dc = dirs[ch]
        nr, nc = snake[0][0] + dr, snake[0][1] + dc
        if not (0 <= nr < r and 0 <= nc < c) or grid[nr][nc] == "#":
            return f"dead step={step} score={score}\n"
        grow = (nr, nc) in food
        tail = snake[-1]
        body = set(snake if grow else snake[:-1])
        if (nr, nc) in body:
            return f"dead step={step} score={score}\n"
        snake.insert(0, (nr, nc))
        if grow:
            food.remove((nr, nc))
            score += 1
        else:
            snake.pop()
    return f"alive length={len(snake)} score={score}\n"

def o_T055(case):
    parts = case["stdin"].strip().split()
    if len(parts) != 3:
        return "invalid\n"
    piece, frm, to = parts
    if len(frm) != 2 or len(to) != 2:
        return "invalid\n"
    def sq(s):
        return ord(s[0]) - 97, int(s[1]) - 1
    try:
        x1, y1 = sq(frm); x2, y2 = sq(to)
    except Exception:
        return "invalid\n"
    if not (0 <= x1 < 8 and 0 <= y1 < 8 and 0 <= x2 < 8 and 0 <= y2 < 8) or (x1, y1) == (x2, y2):
        return "invalid\n"
    dx, dy = abs(x2 - x1), abs(y2 - y1)
    p = piece.upper()
    if p == "N":
        ok = (dx, dy) in ((1, 2), (2, 1))
    elif p == "B":
        ok = dx == dy
    elif p == "R":
        ok = dx == 0 or dy == 0
    elif p == "Q":
        ok = dx == dy or dx == 0 or dy == 0
    elif p == "K":
        ok = max(dx, dy) == 1
    elif p == "P":
        ok = dx == 0 and ((piece == "P" and y2 == y1 + 1) or (piece == "p" and y2 == y1 - 1))
    else:
        return "invalid\n"
    return ("valid\n" if ok else "invalid\n")

def o_T056(case):
    rows = case["stdin"].splitlines()
    if len(rows) != 6 or any(len(r) != 7 for r in rows):
        return "invalid\n"
    for p in ("R", "Y"):
        for i in range(6):
            for j in range(7):
                for di, dj in ((0,1),(1,0),(1,1),(1,-1)):
                    ok = True
                    for k in range(4):
                        ni, nj = i + di*k, j + dj*k
                        if not (0 <= ni < 6 and 0 <= nj < 7 and rows[ni][nj] == p):
                            ok = False
                            break
                    if ok:
                        return p + "\n"
    if all(c != "." for r in rows for c in r):
        return "draw\n"
    return "none\n"

def o_T057(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2:
        return "ERR\n"
    r, c = map(int, lines[0].split())
    g = [lines[1+i].ljust(c, ".") for i in range(r)]
    try:
        rr, cc = map(int, lines[1+r].split())
    except Exception:
        return "ERR\n"
    if not (0 <= rr < r and 0 <= cc < c):
        return "ERR\n"
    if g[rr][cc] == "*":
        return "boom\n"
    n = 0
    for di in (-1, 0, 1):
        for dj in (-1, 0, 1):
            if di == 0 and dj == 0:
                continue
            ni, nj = rr + di, cc + dj
            if 0 <= ni < r and 0 <= nj < c and g[ni][nj] == "*":
                n += 1
    return f"adjacent={n}\n"

def o_T058(case):
    lines = case["stdin"].splitlines()
    if not lines:
        return "ERR\n"
    r, c = map(int, lines[0].split())
    grid = [list(lines[1+i].ljust(c, "#")) for i in range(r)]
    moves = lines[1+r].strip() if len(lines) > 1+r else ""
    pr = pc = -1
    boxes = set()
    goals = set()
    for i in range(r):
        for j in range(c):
            ch = grid[i][j]
            if ch == "@":
                pr, pc = i, j
            elif ch == "$":
                boxes.add((i, j))
            elif ch == "*":
                boxes.add((i, j)); goals.add((i, j))
            elif ch == ".":
                goals.add((i, j))
            elif ch == "+":
                pr, pc = i, j; goals.add((i, j))
    if pr < 0:
        return "ERR\n"
    dirs = {"U": (-1, 0), "D": (1, 0), "L": (0, -1), "R": (0, 1)}
    for ch in moves:
        if ch not in dirs:
            return "ERR\n"
        dr, dc = dirs[ch]
        nr, nc = pr + dr, pc + dc
        if not (0 <= nr < r and 0 <= nc < c) or (nr, nc) in {(i,j) for i in range(r) for j in range(c) if grid[i][j] == "#"}:
            continue
        if (nr, nc) in boxes:
            br, bc = nr + dr, nc + dc
            if not (0 <= br < r and 0 <= bc < c) or (br, bc) in boxes or grid[br][bc] == "#":
                continue
            boxes.remove((nr, nc)); boxes.add((br, bc))
        pr, pc = nr, nc
    on = sum(1 for b in boxes if b in goals)
    if on == len(boxes) and len(boxes) > 0:
        return f"win moves={len(moves)} boxes={on}/{len(boxes)}\n"
    return f"stuck moves={len(moves)} boxes={on}/{len(boxes)}\n"

def o_T059(case):
    rows = case["stdin"].splitlines()
    if len(rows) != 9 or any(len(r) != 9 for r in rows):
        return "invalid\n"
    digits = "123456789"
    for i in range(9):
        if sorted(rows[i]) != list(digits):
            return f"row={i}\n"
    for j in range(9):
        if sorted(rows[i][j] for i in range(9)) != list(digits):
            return f"col={j}\n"
    for br in range(0, 9, 3):
        for bc in range(0, 9, 3):
            vals = sorted(rows[br+i][bc+j] for i in range(3) for j in range(3))
            if vals != list(digits):
                return f"box={br//3},{bc//3}\n"
    return "valid\n"

def o_T060(case):
    lines = case["stdin"].splitlines()
    word = lines[0].strip() if lines else ""
    guesses = lines[1].strip() if len(lines) > 1 else ""
    if not word:
        return "ERR\n"
    wrong = 0
    used = set()
    for g in guesses:
        if g in used:
            continue
        used.add(g)
        if g not in word:
            wrong += 1
            if wrong >= 6:
                return f"lost wrong={wrong} pattern={''.join(c if c in used else '_' for c in word)}\n"
    pattern = "".join(c if c in used else "_" for c in word)
    if all(c in used for c in word):
        return f"won wrong={wrong} pattern={pattern}\n"
    return f"playing wrong={wrong} pattern={pattern}\n"

def o_T061(case):
    w = l = d = 0
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) != 2:
            continue
        a, b = p
        if a not in "RPS" or b not in "RPS":
            continue
        if a == b:
            d += 1
        elif (a, b) in (("R", "S"), ("S", "P"), ("P", "R")):
            w += 1
        else:
            l += 1
    return f"wins={w} losses={l} draws={d}\n"

def o_T062(case):
    parts = case["stdin"].strip().split()
    if not parts:
        return "ERR\n"
    vals = []
    aces = 0
    for c in parts:
        c = c.upper()
        if c in ("J", "Q", "K", "10"):
            vals.append(10)
        elif c == "A":
            vals.append(1); aces += 1
        elif c.isdigit() and 2 <= int(c) <= 9:
            vals.append(int(c))
        else:
            return "ERR\n"
    total = sum(vals)
    for _ in range(aces):
        if total + 10 <= 21:
            total += 10
    return ("bust\n" if total > 21 else f"{total}\n")

def o_T063(case):
    cards = case["stdin"].split()
    if len(cards) != 5:
        return "ERR\n"
    ranks = []
    suits = []
    order = "23456789TJQKA"
    for card in cards:
        c = card.upper()
        if len(c) == 3 and c.startswith("10"):
            r, s = "T", c[2]
        elif len(c) == 2:
            r, s = c[0], c[1]
        else:
            return "ERR\n"
        if r not in order or s not in "SHDC":
            return "ERR\n"
        ranks.append(r); suits.append(s)
    counts = collections.Counter(ranks)
    vals = sorted(counts.values(), reverse=True)
    uniq = sorted(order.index(r) for r in counts)
    straight = len(uniq) == 5 and (uniq[-1] - uniq[0] == 4 or uniq == [0, 1, 2, 3, 12])
    flush = len(set(suits)) == 1
    if straight and flush:
        rank = "straight_flush"
    elif vals[0] == 4:
        rank = "four_of_kind"
    elif vals[0] == 3 and len(vals) > 1 and vals[1] == 2:
        rank = "full_house"
    elif flush:
        rank = "flush"
    elif straight:
        rank = "straight"
    elif vals[0] == 3:
        rank = "three_of_kind"
    elif vals[:2] == [2, 2]:
        rank = "two_pair"
    elif vals[0] == 2:
        rank = "one_pair"
    else:
        rank = "high_card"
    return rank + "\n"

def o_T064(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2:
        return "unreachable\n"
    r, c = map(int, lines[0].split())
    g = [lines[1+i].ljust(c, "#") for i in range(r)]
    sr = sc = er = ec = -1
    for i in range(r):
        for j in range(c):
            if g[i][j] == "S": sr, sc = i, j
            elif g[i][j] == "E": er, ec = i, j
    if sr < 0 or er < 0:
        return "unreachable\n"
    dist = [[-1]*c for _ in range(r)]
    q = collections.deque([(sr, sc)])
    dist[sr][sc] = 0
    while q:
        i, j = q.popleft()
        for di, dj in ((1,0),(-1,0),(0,1),(0,-1)):
            ni, nj = i+di, j+dj
            if 0 <= ni < r and 0 <= nj < c and g[ni][nj] != "#" and dist[ni][nj] < 0:
                dist[ni][nj] = dist[i][j] + 1
                q.append((ni, nj))
    if dist[er][ec] < 0:
        return "unreachable\n"
    return f"steps={dist[er][ec]}\n"

def o_T065(case):
    rows = [l for l in case["stdin"].splitlines() if l]
    if len(rows) < 1 or any(len(r) != 10 for r in rows):
        return "ERR\n"
    cleared = sum(1 for r in rows if all(c == "#" for c in r))
    return f"cleared={cleared} rows_left={len(rows) - cleared}\n"

def o_T066(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2:
        return "ERR\n"
    secret, guess = lines[0].strip(), lines[1].strip()
    if len(secret) != 4 or len(guess) != 4 or not secret.isdigit() or not guess.isdigit():
        return "ERR\n"
    black = sum(1 for a, b in zip(secret, guess) if a == b)
    sc = collections.Counter(secret)
    gc = collections.Counter(guess)
    common = sum(min(sc[d], gc[d]) for d in "0123456789")
    white = common - black
    return f"black={black} white={white}\n"

def o_T067(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2:
        return "missing\n"
    r, c = map(int, lines[0].split())
    grid = [lines[1+i].ljust(c, ".") for i in range(r)]
    word = lines[1+r].strip() if len(lines) > 1+r else ""
    dirs = [("E",0,1),("SE",1,1),("S",1,0),("SW",1,-1),("W",0,-1),("NW",-1,-1),("N",-1,0),("NE",-1,1)]
    for i in range(r):
        for j in range(c):
            for name, di, dj in dirs:
                ok = True
                for k, ch in enumerate(word):
                    ni, nj = i+di*k, j+dj*k
                    if not (0 <= ni < r and 0 <= nj < c and grid[ni][nj] == ch):
                        ok = False; break
                if ok and word:
                    return f"found {i} {j} {name}\n"
    return "missing\n"

def o_T068(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 5:
        return "ERR\n"
    board = lines[:5]
    if any(len(r) != 5 for r in board):
        return "ERR\n"
    shots = lines[5].split() if len(lines) > 5 else []
    total = sum(r.count("#") for r in board)
    hits = 0; misses = 0
    for sh in shots:
        if len(sh) != 2 or not sh[0].isdigit() or not sh[1].isdigit():
            continue
        r, c = int(sh[0]), int(sh[1])
        if not (0 <= r < 5 and 0 <= c < 5):
            continue
        if board[r][c] == "#":
            hits += 1
        else:
            misses += 1
    # count distinct ship cells hit
    hit_cells = set()
    for sh in shots:
        if len(sh) == 2 and sh.isdigit():
            r, c = int(sh[0]), int(sh[1])
            if 0 <= r < 5 and 0 <= c < 5 and board[r][c] == "#":
                hit_cells.add((r, c))
    sunk = len(hit_cells) == total and total > 0
    return f"hits={len(hit_cells)} misses={misses} sunk={'yes' if sunk else 'no'}\n"

def o_T069(case):
    heaps = []
    for tok in case["stdin"].split():
        try:
            heaps.append(int(tok))
        except Exception:
            return "ERR\n"
    if not heaps or any(h < 0 for h in heaps):
        return "ERR\n"
    x = 0
    for h in heaps:
        x ^= h
    return ("first\n" if x != 0 else "second\n")

def o_T070(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 5:
        return "ERR\n"
    board = []
    for i in range(5):
        p = lines[i].split()
        if len(p) != 5:
            return "ERR\n"
        board.append([int(x) for x in p])
    called = set()
    if len(lines) > 5:
        for x in lines[5].split():
            try:
                called.add(int(x))
            except Exception:
                pass
    marked = [[board[i][j] in called for j in range(5)] for i in range(5)]
    bingo = any(all(marked[i][j] for j in range(5)) for i in range(5)) or \
            any(all(marked[i][j] for i in range(5)) for j in range(5)) or \
            all(marked[i][i] for i in range(5)) or all(marked[i][4-i] for i in range(5))
    n = sum(1 for i in range(5) for j in range(5) if marked[i][j])
    return f"bingo={'yes' if bingo else 'no'} marked={n}\n"

def o_T071(case):
    parts = case["stdin"].strip().split()
    if len(parts) != 2 or len(parts[0]) != 1 or len(parts[1]) != 2:
        return "ERR\n"
    piece, sq = parts
    if piece not in "rRbB" or not ("a" <= sq[0] <= "h" and "1" <= sq[1] <= "8"):
        return "ERR\n"
    x, y = ord(sq[0]) - 97, int(sq[1]) - 1
    moves = []
    if piece == "r":
        dirs = [(-1, -1), (1, -1)]
    elif piece == "b":
        dirs = [(-1, 1), (1, 1)]
    else:
        dirs = [(-1, -1), (-1, 1), (1, -1), (1, 1)]
    for dx, dy in dirs:
        nx, ny = x + dx, y + dy
        if 0 <= nx < 8 and 0 <= ny < 8:
            moves.append(chr(97+nx) + str(ny+1))
    moves.sort()
    return (" ".join(moves) + "\n") if moves else "none\n"

def o_T072(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2:
        return "ERR\n"
    secret, guess = lines[0].strip(), lines[1].strip()
    if len(secret) != 5 or len(guess) != 5 or not secret.isalpha() or not guess.isalpha():
        return "ERR\n"
    secret = secret.lower(); guess = guess.lower()
    res = ["_"] * 5
    remaining = list(secret)
    for i in range(5):
        if guess[i] == secret[i]:
            res[i] = "G"
            remaining[i] = ""
    for i in range(5):
        if res[i] == "G":
            continue
        if guess[i] in remaining:
            res[i] = "Y"
            remaining[remaining.index(guess[i])] = ""
        else:
            res[i] = "."
    return "".join(res) + "\n"

def o_T073(case):
    lines = case["stdin"].splitlines()
    if len(lines) != 5 or any(len(r) != 5 for r in lines):
        return "ERR\n"
    g = lines
    captured = 0
    for i in range(5):
        for j in range(5):
            if g[i][j] == "W":
                lib = False
                for di, dj in ((1,0),(-1,0),(0,1),(0,-1)):
                    ni, nj = i+di, j+dj
                    if 0 <= ni < 5 and 0 <= nj < 5 and g[ni][nj] == ".":
                        lib = True
                if not lib:
                    captured += 1
    return f"captured={captured}\n"

def o_T074(case):
    lines = case["stdin"].splitlines()
    if not lines:
        return "ERR\n"
    pos = 0
    ladders = {3: 11, 8: 15}
    snakes = {14: 5, 17: 7}
    rolls = lines[0].split()
    try:
        for tok in rolls:
            n = int(tok)
            if n < 1 or n > 6:
                return "ERR\n"
            pos += n
            if pos > 20:
                pos = 20
            if pos in ladders:
                pos = ladders[pos]
            if pos in snakes:
                pos = snakes[pos]
    except Exception:
        return "ERR\n"
    return f"pos={pos}\n"

def o_T075(case):
    pts = case["stdin"].strip()
    if not pts or any(c not in "AB" for c in pts):
        return "ERR\n"
    a = b = 0
    winner = None
    for c in pts:
        if c == "A": a += 1
        else: b += 1
        if (a >= 25 or b >= 25) and abs(a - b) >= 2:
            winner = "A" if a > b else "B"
            break
    if winner:
        return f"winner={winner} score={a}-{b}\n"
    return f"playing score={a}-{b}\n"

def o_T076(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    q = int(lines[0].strip())
    jobs = []
    for line in lines[1:]:
        p = line.split()
        if len(p) == 3:
            jobs.append((int(p[1]), p[0], int(p[2])))
    jobs.sort(key=lambda x: (x[0], x[1]))
    # maintain ready queue; simulate time
    jobs = [[arr, jid, burst, burst] for arr, jid, burst in jobs]
    t = 0; idx = 0; queue = []; out = []
    while idx < len(jobs) or queue:
        while idx < len(jobs) and jobs[idx][0] <= t:
            queue.append(idx); idx += 1
        if not queue:
            t = jobs[idx][0]
            continue
        ji = queue.pop(0)
        run = min(q, jobs[ji][3])
        t += run
        jobs[ji][3] -= run
        # arrivals during run become ready before re-queue? standard: requeue after current quantum
        while idx < len(jobs) and jobs[idx][0] <= t:
            queue.append(idx); idx += 1
        if jobs[ji][3] == 0:
            out.append(f"{jobs[ji][1]} end={t}")
        else:
            queue.append(ji)
    out.append(f"makespan={t}")
    return "\n".join(out) + "\n"

def o_T077(case):
    blocks = [(0, 64)]
    allocs = {}
    out = []
    nid = 0
    def merge():
        nonlocal blocks
        blocks.sort()
        changed = True
        while changed:
            changed = False
            for j in range(len(blocks) - 1):
                s1, z1 = blocks[j]
                s2, z2 = blocks[j + 1]
                if z1 == z2 and s1 + z1 == s2 and s1 % (z1 * 2) == 0:
                    blocks[j] = (s1, z1 * 2)
                    del blocks[j + 1]
                    changed = True
                    break
    for line in case["stdin"].splitlines():
        p = line.split()
        if not p: continue
        if p[0] == "ALLOC" and len(p) >= 2:
            try: req = int(p[1])
            except Exception:
                out.append("err"); continue
            if req <= 0:
                out.append("err"); continue
            size = 1
            while size < req:
                size *= 2
            if size > 64:
                out.append("fail"); continue
            found = None
            for i, (start, sz) in enumerate(blocks):
                if sz >= size:
                    found = i; break
            if found is None:
                out.append("fail"); continue
            start, sz = blocks.pop(found)
            while sz > size:
                sz //= 2
                blocks.append((start + sz, sz))
            blocks.sort()
            nid += 1
            allocs[str(nid)] = (start, size)
            out.append(f"ok id={nid} start={start} size={size}")
        elif p[0] == "FREE" and len(p) == 2 and p[1] in allocs:
            start, size = allocs.pop(p[1])
            blocks.append((start, size))
            merge()
            out.append("freed")
        else:
            out.append("err")
    out.append(f"free_blocks={len(blocks)}")
    return "\n".join(out) + "\n"

def o_T078(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    cap = int(lines[0].strip())
    if cap <= 0: return "ERR\n"
    cache = collections.OrderedDict()
    out = []
    for line in lines[1:]:
        k = line.strip()
        if not k: continue
        if k in cache:
            cache.move_to_end(k, last=False)
            out.append("hit")
        else:
            ev = "-"
            if len(cache) >= cap:
                old, _ = cache.popitem(last=True)
                ev = old
            cache[k] = True
            cache.move_to_end(k, last=False)
            out.append(f"miss evict={ev}")
    out.append("cache=" + ",".join(cache.keys()))
    return "\n".join(out) + "\n"

def o_T079(case):
    data = {}
    out = []
    for line in case["stdin"].splitlines():
        p = line.split(" ", 2)
        if not p: continue
        if p[0] == "SET" and len(p) >= 3:
            data[p[1]] = p[2]
        elif p[0] == "DEL" and len(p) >= 2:
            data.pop(p[1], None)
        elif p[0] == "CHK":
            out.append("chk=" + ",".join(f"{k}:{data[k]}" for k in sorted(data)))
    for k in sorted(data):
        out.append(f"{k}={data[k]}")
    out.append(f"count={len(data)}")
    return "\n".join(out) + "\n"

def o_T080(case):
    hx = case["stdin"].strip().replace(" ", "")
    if len(hx) < 40: return "invalid\n"
    try:
        b = bytes.fromhex(hx[:40])
    except Exception:
        return "invalid\n"
    if b[:4] != b"\x7fELF": return "invalid\n"
    cls = {1: "32", 2: "64"}.get(b[4])
    end = {1: "little", 2: "big"}.get(b[5])
    if not cls or not end: return "invalid\n"
    order = "little" if b[5] == 1 else "big"
    typ = int.from_bytes(b[16:18], order)
    mach = int.from_bytes(b[18:20], order)
    return f"class={cls} endian={end} type={typ} machine={mach}\n"

def o_T081(case):
    jobs = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) == 3:
            jobs.append((int(p[1]), p[0], int(p[2])))
    jobs.sort(key=lambda x: (x[0], x[1]))
    t = 0; out = []
    for pr, jid, burst in jobs:
        t += burst
        out.append(f"{jid} end={t}")
    out.append(f"total={t}")
    return "\n".join(out) + "\n"

def o_T082(case):
    map_ = {}
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) == 3 and p[0] == "MAP":
            map_[int(p[1])] = int(p[2])
            out.append("ok")
        elif len(p) == 2 and p[0] == "ACCESS":
            vpn = int(p[1])
            out.append(f"ppn={map_[vpn]}" if vpn in map_ else "fault")
        elif len(p) == 2 and p[0] == "UNMAP":
            if map_.pop(int(p[1]), None) is not None:
                out.append("ok")
            else:
                out.append("fault")
    out.append(f"mappings={len(map_)}")
    return "\n".join(out) + "\n"

def o_T083(case):
    slabs = []
    allocs = {}
    next_id = 1
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if not p: continue
        if p[0] == "ALLOC":
            chosen = None
            for si, occ in enumerate(slabs):
                for slot in range(4):
                    if not occ[slot]:
                        chosen = (si, slot); break
                if chosen is not None:
                    break
            if chosen is None:
                slabs.append([False, False, False, False])
                chosen = (len(slabs) - 1, 0)
            si, slot = chosen
            slabs[si][slot] = True
            oid = next_id; next_id += 1
            allocs[oid] = (si, slot)
            out.append(f"ok id={oid} slab={si} slot={slot}")
        elif p[0] == "FREE" and len(p) == 2 and p[1].isdigit() and int(p[1]) in allocs:
            si, slot = allocs.pop(int(p[1]))
            slabs[si][slot] = False
            out.append("freed")
        else:
            out.append("err")
    used = sum(1 for occ in slabs for x in occ if x)
    out.append(f"slabs={len(slabs)} used={used}")
    return "\n".join(out) + "\n"

def o_T084(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    cap = int(lines[0].strip())
    buf = []
    out = []
    for line in lines[1:]:
        p = line.split()
        if not p: continue
        if p[0] == "W" and len(p) >= 2:
            ch = p[1][0]
            if len(buf) >= cap:
                out.append("full")
            else:
                buf.append(ch); out.append("ok")
        elif p[0] == "R":
            if buf:
                out.append(buf.pop(0))
            else:
                out.append("empty")
    out.append(f"count={len(buf)} buf={''.join(buf)}")
    return "\n".join(out) + "\n"

def o_T085(case):
    timers = []
    now = 0
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) == 3 and p[0] == "SET":
            timers.append((now + int(p[2]), p[1]))
            out.append("ok")
        elif len(p) == 2 and p[0] == "TICK":
            now += int(p[1])
            ready = sorted([(d, i) for d, i in timers if d <= now])
            for d, i in ready:
                out.append(f"fire {i}")
                timers.remove((d, i))
    out.append(f"now={now} pending={len(timers)}")
    return "\n".join(out) + "\n"

def o_T086(case):
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if not p: continue
        try:
            nr = int(p[0])
        except Exception:
            out.append("EINVAL"); continue
        if nr == 1 and len(p) == 3:
            out.append(str(int(p[1]) + int(p[2])))
        elif nr == 2 and len(p) == 3:
            out.append(str(int(p[1]) - int(p[2])))
        elif nr == 3 and len(p) == 3:
            out.append(str(int(p[1]) * int(p[2])))
        elif nr == 4 and len(p) == 3:
            out.append(p[1][:int(p[2])] if int(p[2]) >= 0 else "")
        else:
            out.append("ENOSYS")
    return "\n".join(out) + "\n"

def o_T087(case):
    pending = {}
    blocked = {}
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) != 2: continue
        cmd, sig = p[0], int(p[1])
        if cmd == "RAISE":
            pending[sig] = pending.get(sig, 0) + 1
        elif cmd == "BLOCK":
            blocked[sig] = True
        elif cmd == "UNBLOCK":
            blocked.pop(sig, None)
            if pending.get(sig, 0) > 0:
                out.append(f"deliver {sig}")
                pending[sig] -= 1
    out.append(f"pending={sum(pending.values())}")
    return "\n".join(out) + "\n"

def o_T088(case):
    owner = None
    wait = []
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) != 2: continue
        op, pid = p
        if op == "LOCK":
            if owner is None:
                owner = pid; out.append("acquired")
            else:
                wait.append(pid); out.append("wait")
        elif op == "UNLOCK":
            if owner != pid:
                out.append("err")
            elif wait:
                owner = wait.pop(0); out.append(f"owner={owner}")
            else:
                owner = None; out.append("free")
        else:
            out.append("err")
    out.append(f"owner={owner if owner is not None else 'none'} wait={len(wait)}")
    return "\n".join(out) + "\n"

def o_T089(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    permits = int(lines[0].strip())
    waiters = []
    out = []
    for line in lines[1:]:
        p = line.split()
        if not p: continue
        if p[0] == "P" and len(p) == 2:
            if permits > 0:
                permits -= 1; out.append("go")
            else:
                waiters.append(p[1]); out.append("wait")
        elif p[0] == "V":
            if waiters:
                w = waiters.pop(0); out.append(f"go {w}")
            else:
                permits += 1; out.append("ok")
    out.append(f"permits={permits} waiting={len(waiters)}")
    return "\n".join(out) + "\n"

def o_T090(case):
    paths = set()
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) < 2: continue
        if p[0] == "MKDIR" and len(p) == 2:
            path = p[1]
            if path in paths or not path.startswith("/"):
                out.append("err")
            else:
                paths.add(path); out.append("ok")
        elif p[0] == "CREATE" and len(p) == 2:
            path = p[1]
            if path in paths or not path.startswith("/"):
                out.append("err")
            else:
                paths.add(path); out.append("ok")
        elif p[0] == "LIST" and len(p) == 2:
            prefix = p[1].rstrip("/") + "/"
            names = sorted(x[len(prefix):] for x in paths if x.startswith(prefix) and "/" not in x[len(prefix):])
            out.append("list=" + ",".join(names))
        else:
            out.append("err")
    out.append(f"entries={len(paths)}")
    return "\n".join(out) + "\n"

def o_T091(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    n = int(lines[0].strip())
    nxt = [int(x) for x in lines[1].strip().split()]
    if len(nxt) != n:
        return "ERR\n"
    out = []
    for line in lines[2:]:
        start = int(line.strip())
        if not (0 <= start < n):
            out.append("invalid")
            continue
        seen = set()
        chain = []
        cur = start
        while cur != -1:
            if cur in seen or cur < 0 or cur >= n:
                chain = None; break
            seen.add(cur); chain.append(cur); cur = nxt[cur]
        if chain is None:
            out.append("loop")
        else:
            out.append("chain " + "->".join(str(x) for x in chain))
    return "\n".join(out) + "\n"

def o_T092(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    n = int(lines[0].strip())
    rows = []
    for line in lines[1:1+n]:
        p = line.split()
        if len(p) == 3:
            rows.append((int(p[1]), int(p[0]), p[2]))
    rows.sort()
    out = [f"{irq} {h}" for pr, irq, h in rows]
    out.append(f"count={len(rows)}")
    return "\n".join(out) + "\n"

def o_T093(case):
    tokens = case["stdin"].split()
    kv = {}
    flags = set()
    for t in tokens:
        if "=" in t:
            k, v = t.split("=", 1)
            if k: kv[k] = v
        else:
            flags.add(t)
    out = [f"{k}={kv[k]}" for k in sorted(kv)] + [f for f in sorted(flags)]
    return ("\n".join(out) + "\n") if out else ""

def o_T094(case):
    items = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) == 3:
            try:
                items.append((int(p[0]), int(p[1]), p[2]))
            except Exception:
                pass
    if not items:
        return ""
    items.sort()
    merged = []
    for s, e, name in items:
        if merged and merged[-1][2] == name and s <= merged[-1][1]:
            merged[-1] = (merged[-1][0], max(merged[-1][1], e), name)
        else:
            merged.append((s, e, name))
    return "".join(f"{s}-{e} {name}\n" for s, e, name in merged)

def o_T095(case):
    data = case["stdin"].encode()
    crc = 0xFFFFFFFF
    for b in data:
        crc ^= b
        for _ in range(8):
            crc = (crc >> 1) ^ 0x82F63B78 if crc & 1 else crc >> 1
    crc ^= 0xFFFFFFFF
    return f"{crc:08x}\n"

def o_T096(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    cap = int(lines[0].strip())
    buf = []
    dropped = 0
    for line in lines[1:]:
        if cap <= 0:
            dropped += 1; continue
        if len(buf) >= cap:
            buf.pop(0); dropped += 1
        buf.append(line)
    out = list(buf) + [f"dropped={dropped} lines={len(buf)}"]
    return "\n".join(out) + "\n"

def o_T097(case):
    procs = {}
    nextpid = 1
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if not p: continue
        if p[0] == "FORK" and len(p) == 2:
            try:
                ppid = int(p[1])
            except Exception:
                out.append("err"); continue
            if ppid != 0 and ppid not in procs:
                out.append("err"); continue
            pid = nextpid; nextpid += 1
            procs[pid] = ppid
            out.append(f"pid={pid} ppid={ppid}")
        elif p[0] == "EXIT" and len(p) == 2:
            try:
                pid = int(p[1])
            except Exception:
                out.append("err"); continue
            if pid in procs:
                del procs[pid]; out.append("ok")
            else:
                out.append("err")
        elif p[0] == "PS":
            out.append("ps=" + ",".join(str(x) for x in sorted(procs)))
        else:
            out.append("err")
    out.append(f"live={len(procs)}")
    return "\n".join(out) + "\n"

def o_T098(case):
    p = case["stdin"].split()
    if len(p) != 3: return "ERR\n"
    va_bits, page_bits = int(p[0]), int(p[1])
    addr = int(p[2], 16)
    if not (1 <= page_bits < va_bits <= 64): return "ERR\n"
    offset_bits = page_bits
    pfn_bits = va_bits - page_bits
    offset = addr & ((1 << offset_bits) - 1)
    pfn = (addr >> offset_bits) & ((1 << pfn_bits) - 1)
    return f"pfn={pfn} offset={offset}\n"

def o_T099(case):
    nodes = set()
    edges = {}
    indeg = {}
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) >= 2 and p[0] != "#":
            a, b = p[0], p[1]
            nodes.add(a); nodes.add(b)
            edges.setdefault(a, []).append(b)
            indeg.setdefault(b, 0)
            indeg[b] = indeg.get(b, 0) + 1
            indeg.setdefault(a, 0)
    if not nodes:
        return "order=\n"
    ready = sorted(n for n in nodes if indeg.get(n, 0) == 0)
    order = []
    while ready:
        n = ready.pop(0)
        order.append(n)
        for m in sorted(edges.get(n, [])):
            indeg[m] -= 1
            if indeg[m] == 0:
                ready.append(m); ready.sort()
    if len(order) != len(nodes):
        return "cycle\n"
    return "order=" + ",".join(order) + "\n"

def o_T100(case):
    counts = {}
    total = 0
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) == 3:
            try:
                nr = int(p[1]); ms = int(p[2])
            except Exception:
                continue
            total += ms
            c = counts.setdefault(nr, [0, 0])
            c[0] += 1; c[1] += ms
    out = []
    for nr in sorted(counts):
        c, ms = counts[nr]
        out.append(f"syscall {nr} count={c} ms={ms}")
    out.append(f"total_ms={total}")
    return "\n".join(out) + "\n"

def o_T101(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    cap = int(lines[0].strip())
    q = []
    out = []
    for line in lines[1:]:
        p = line.split()
        if not p: continue
        if p[0] == "TX" and len(p) >= 2:
            ch = p[1][0]
            if len(q) >= cap:
                out.append("full")
            else:
                q.append(ch); out.append("queued")
        elif p[0] == "FLUSH":
            out.append("flush=" + "".join(q)); q = []
        elif p[0] == "STATUS":
            out.append(f"count={len(q)}")
        else:
            out.append("err")
    out.append(f"count={len(q)}")
    return "\n".join(out) + "\n"

def o_T102(case):
    mem = [0] * 16
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) == 3 and p[0] == "WRITE":
            try:
                a, v = int(p[1]), int(p[2])
                if 0 <= a < 16 and 0 <= v <= 255:
                    mem[a] = v; out.append("ok")
                else: out.append("err")
            except Exception: out.append("err")
        elif len(p) == 2 and p[0] == "READ":
            try:
                a = int(p[1])
                out.append(str(mem[a]) if 0 <= a < 16 else "err")
            except Exception: out.append("err")
        else: out.append("err")
    out.append("mem=" + ",".join(str(x) for x in mem))
    return "\n".join(out) + "\n"

def o_T103(case):
    state = 0
    cand = None; cnt = 0
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) != 2: continue
        try: t = int(p[0]); lvl = int(p[1])
        except Exception: continue
        if lvl not in (0, 1): continue
        if lvl == state:
            cand = None; cnt = 0
        else:
            if cand == lvl:
                cnt += 1
            else:
                cand = lvl; cnt = 1
            if cnt >= 3:
                state = lvl; out.append(f"change tick={t} level={state}"); cand = None; cnt = 0
    out.append(f"state={state}")
    return "\n".join(out) + "\n"

def o_T104(case):
    mem = {i: 0 for i in range(8)}
    wren = False
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if not p: continue
        if p[0] == "WREN":
            wren = True; out.append("ok")
        elif p[0] == "WRITE" and len(p) == 3:
            try:
                a, v = int(p[1]), int(p[2])
                enabled, wren = wren, False
                if not enabled or not (0 <= a < 8) or not (0 <= v <= 255):
                    out.append("err")
                else:
                    mem[a] = v
                    out.append("ok")
            except ValueError:
                out.append("err")
        elif p[0] == "READ" and len(p) == 2:
            try:
                a = int(p[1])
                out.append(str(mem[a]) if 0 <= a < 8 else "err")
            except Exception: out.append("err")
        elif p[0] == "ERASE":
            for i in range(8): mem[i] = 0
            out.append("ok")
        else:
            out.append("err")
    out.append("mem=" + ",".join(str(mem[i]) for i in range(8)))
    return "\n".join(out) + "\n"

def o_T105(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    P = int(lines[0].strip())
    if P <= 0: return "ERR\n"
    duty = 0
    on_time = off_time = 0
    out = []
    for line in lines[1:]:
        p = line.split()
        if len(p) == 2 and p[0] == "SET":
            try: d = int(p[1])
            except Exception:
                out.append("err"); continue
            d = max(0, min(P, d))
            duty = d
            out.append(f"ok on={d} off={P-d}")
        elif len(p) == 2 and p[0] == "TICK":
            n = int(p[1])
            on_time += duty * n
            off_time += (P - duty) * n
            out.append(f"tick={n}")
    out.append(f"on_time={on_time} off_time={off_time}")
    return "\n".join(out) + "\n"

def o_T106(case):
    vals = []
    for tok in case["stdin"].split():
        try: vals.append(int(tok))
        except Exception: pass
    if not vals: return "count=0\n"
    s = sum(vals)
    return f"count={len(vals)} sum={s} min={min(vals)} max={max(vals)} avg={int(s/len(vals))}\n"

def o_T107(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    p = lines[0].split()
    if len(p) != 2: return "ERR\n"
    off, scale_num = int(p[0]), int(p[1])
    out = []
    for line in lines[1:]:
        t = line.strip()
        if not t: continue
        try: raw = int(t)
        except Exception: continue
        val = int((raw * scale_num) / 100) + off
        out.append(str(val))
    return ("\n".join(out) + "\n") if out else ""

def o_T108(case):
    acc = {"X": [], "Y": [], "Z": []}
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) == 2 and p[0] in acc:
            try: acc[p[0]].append(int(p[1]))
            except Exception: pass
    out = []
    for ax in ("X", "Y", "Z"):
        v = acc[ax]
        if v:
            out.append(f"{ax} count={len(v)} sum={sum(v)} min={min(v)} max={max(v)}")
        else:
            out.append(f"{ax} count=0 sum=0 min=0 max=0")
    return "\n".join(out) + "\n"

def o_T109(case):
    g = [[0] * 8 for _ in range(8)]
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if not p: continue
        if p[0] == "CLEAR":
            g = [[0] * 8 for _ in range(8)]; out.append("ok")
        elif p[0] == "SET" and len(p) == 4:
            try:
                x, y, v = int(p[1]), int(p[2]), int(p[3])
                if 0 <= x < 8 and 0 <= y < 8 and v in (0, 1):
                    g[y][x] = v; out.append("ok")
                else: out.append("err")
            except Exception: out.append("err")
        else: out.append("err")
    out.append("display=")
    for r in g:
        out.append("".join("#" if c else "." for c in r))
    return "\n".join(out) + "\n"

def o_T110(case):
    keys = "123A456B789C*0#D"
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) != 2: continue
        try: r, c = int(p[0]), int(p[1])
        except Exception: continue
        if 0 <= r < 4 and 0 <= c < 4:
            out.append(f"key={keys[r*4+c]}")
        else:
            out.append("none")
    return ("\n".join(out) + "\n") if out else ""

def o_T111(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: now = int(lines[0].strip())
    except Exception: return "ERR\n"
    out = []
    for line in lines[1:]:
        p = line.split()
        if len(p) == 2 and p[0] == "SET":
            now = int(p[1])
        elif len(p) == 2 and p[0] == "TICK":
            now += int(p[1])
        elif len(p) == 1 and p[0] == "READ":
            t = now % 86400
            if t < 0: t += 86400
            h = t // 3600; m = (t % 3600) // 60; s = t % 60
            out.append(f"{h:02d}:{m:02d}:{s:02d}")
        else:
            out.append("err")
    return ("\n".join(out) + "\n") if out else ""

def o_T112(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    timeout = int(lines[0].strip())
    if timeout <= 0: return "ERR\n"
    now = 0; last = 0
    reset = False
    out = []
    for line in lines[1:]:
        p = line.split()
        if len(p) == 2 and p[0] == "TICK":
            now += int(p[1])
            if now - last >= timeout:
                out.append(f"reset tick={now}"); reset = True; break
        elif len(p) == 1 and p[0] == "KICK":
            last = now; out.append("kicked")
        else:
            out.append("err")
    if not reset:
        out.append(f"alive tick={now}")
    return "\n".join(out) + "\n"

def o_T113(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    cap = int(lines[0].strip())
    q = []
    nid = 0
    out = []
    for line in lines[1:]:
        p = line.split()
        if len(p) == 2 and p[0] == "SUBMIT":
            try: n = int(p[1])
            except Exception: out.append("err"); continue
            if len(q) >= cap: out.append("full")
            else:
                nid += 1; q.append((nid, n)); out.append(f"desc id={nid} len={n}")
        elif len(p) == 1 and p[0] == "CONSUME":
            if not q: out.append("empty")
            else:
                i, n = q.pop(0); out.append(f"done id={i} len={n}")
        else:
            out.append("err")
    out.append(f"pending={len(q)}")
    return "\n".join(out) + "\n"

def o_T114(case):
    hx = case["stdin"].strip().replace(" ", "")
    try:
        b = bytes.fromhex(hx)
        if len(b) < 8: return "ERR\n"
    except Exception: return "ERR\n"
    reqtype = b[0]; req = b[1]; value = b[2] | (b[3] << 8); index = b[4] | (b[5] << 8); length = b[6] | (b[7] << 8)
    return f"type={reqtype} req={req} value={value} index={index} length={length}\n"

def o_T115(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2: return "ERR\n"
    try:
        fid, mask = [int(x, 16) for x in lines[0].split()]
    except Exception: return "ERR\n"
    out = []
    for line in lines[1:]:
        try:
            cid = int(line.strip(), 16)
        except Exception:
            out.append("err"); continue
        out.append("pass" if (cid & mask) == (fid & mask) else "drop")
    return "\n".join(out) + "\n"

def o_T116(case):
    hx = case["stdin"].strip().replace(" ", "")
    try:
        data = bytes.fromhex(hx)
    except Exception:
        return "ERR\n"
    crc = 0xFFFF
    for b in data:
        crc ^= b
        for _ in range(8):
            crc = (crc >> 1) ^ 0xA001 if crc & 1 else crc >> 1
    return f"{crc:04x}\n"

def o_T117(case):
    names = {0: "GO_IDLE_STATE", 8: "SEND_IF_COND", 17: "READ_SINGLE_BLOCK", 24: "WRITE_BLOCK", 55: "APP_CMD", 58: "READ_OCR"}
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) != 2: continue
        cmd = p[0].upper()
        if not cmd.startswith("CMD"): out.append("unknown"); continue
        try:
            nr = int(cmd[3:])
        except Exception:
            out.append("unknown"); continue
        arg = p[1]
        if nr in names:
            out.append(f"cmd={names[nr]} arg={arg}")
        else:
            out.append("unknown")
    return ("\n".join(out) + "\n") if out else ""

def o_T118(case):
    hx = case["stdin"].strip().replace(" ", "")
    try:
        b = bytes.fromhex(hx)
        if len(b) < 4: return "ERR\n"
    except Exception: return "ERR\n"
    if b[0] ^ b[1] != 0xFF or b[2] ^ b[3] != 0xFF:
        return "invalid\n"
    return f"addr={b[0]} cmd={b[2]}\n"

def o_T119(case):
    phase = 0
    steps = 0
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if not p: continue
        if p[0] == "STEP" and len(p) == 2:
            try: d = int(p[1])
            except Exception: out.append("err"); continue
            if d not in (1, -1): out.append("err"); continue
            phase = (phase + d) % 4
            if phase < 0: phase += 4
            steps += 1; out.append(f"phase={phase}")
        elif p[0] == "RESET":
            phase = 0; steps = 0; out.append("ok")
        else:
            out.append("err")
    out.append(f"phase={phase} steps={steps}")
    return "\n".join(out) + "\n"

def o_T120(case):
    events = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) == 2 and p[0] in ("ON", "OFF"):
            try: events.append((int(p[1]), p[0]))
            except Exception: pass
    events.sort(key=lambda e: e[0])
    on = False; start = 0; total = 0; out = []
    for t, op in events:
        if op == "ON" and not on:
            on = True; start = t
        elif op == "OFF" and on:
            on = False; total += t - start; out.append(f"interval={start}..{t}")
    if on: out.append(f"open={start}")
    out.append(f"total_on={total}")
    return "\n".join(out) + "\n"

def o_T121(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: cap = int(lines[0].strip())
    except Exception: return "ERR\n"
    if cap < 0: return "ERR\n"
    rem = cap; empty = None
    for idx, line in enumerate(lines[1:], 1):
        try: drain = int(line.strip())
        except Exception: continue
        rem -= drain
        if rem <= 0 and empty is None:
            rem = 0; empty = idx
    return f"remaining={rem} empty_at={'never' if empty is None else empty}\n"

def o_T122(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try:
        a, b, c = [int(x) for x in lines[0].split()]
    except Exception: return "ERR\n"
    out = []
    for line in lines[1:]:
        t = line.strip()
        if not t: continue
        try: x = int(t)
        except Exception: continue
        out.append(str(a * x * x + b * x + c))
    return ("\n".join(out) + "\n") if out else ""

def o_T123(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    p = lines[0].split()
    if len(p) != 2: return "ERR\n"
    lo, hi = int(p[0]), int(p[1])
    out = []
    for line in lines[1:]:
        t = line.strip()
        if not t: continue
        try: a = int(t)
        except Exception: continue
        a = max(0, min(180, a))
        pulse = lo + (hi - lo) * a // 180
        out.append(str(pulse))
    return "\n".join(out) + "\n"

def o_T124(case):
    reg = 0
    out = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if not p: continue
        if p[0] == "SET" and len(p) == 3:
            try: bit, val = int(p[1]), int(p[2])
            except Exception: out.append("err"); continue
            if not (0 <= bit < 8) or val not in (0, 1): out.append("err"); continue
            if val: reg |= (1 << bit)
            else: reg &= ~(1 << bit)
            out.append("ok")
        elif p[0] == "SHIFT" and len(p) == 2:
            if p[1] == "LEFT": reg = (reg << 1) & 0xFF
            elif p[1] == "RIGHT": reg = (reg >> 1) & 0xFF
            else: out.append("err"); continue
            out.append(f"reg={reg}")
        elif p[0] == "READ":
            out.append(f"reg={reg}")
        else:
            out.append("err")
    out.append(f"reg={reg}")
    return "\n".join(out) + "\n"

def o_T125(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try:
        ra, rb, rc, dur = [int(x) for x in lines[0].split()]
    except Exception: return "ERR\n"
    if min(ra, rb, rc) <= 0 or dur < 0: return "ERR\n"
    def cnt(rate): return (dur // rate) + 1 if dur >= 0 else 0
    return f"A={cnt(ra)} B={cnt(rb)} C={cnt(rc)}\n"

def o_T126(case):
    items = []
    out = []
    for line in lines_of(case):
        p = line.split(" ", 2)
        if not p: continue
        cmd = p[0].strip()
        if cmd == "ADD" and len(p) >= 2:
            items.append([line[4:], False])
            out.append("ok")
        elif cmd == "DONE" and len(p) == 2:
            try: idx = int(p[1]) - 1
            except Exception: out.append("err"); continue
            if 0 <= idx < len(items): items[idx][1] = True; out.append("ok")
            else: out.append("err")
        elif cmd == "REMOVE" and len(p) == 2:
            try: idx = int(p[1]) - 1
            except Exception: out.append("err"); continue
            if 0 <= idx < len(items): items.pop(idx); out.append("ok")
            else: out.append("err")
        elif cmd == "LIST":
            for i, (text, done) in enumerate(items, 1):
                out.append(f"{i} {'x' if done else '_'} {text}")
            out.append(f"total={len(items)} done={sum(1 for _, d in items if d)}")
        else:
            out.append("err")
    return "\n".join(out) + "\n"

def o_T127(case):
    files = {k: str(v) for k, v in (case.get("files") or {}).items()}
    out = []
    for line in lines_of(case):
        p = line.split(" ", 2)
        if not p: continue
        cmd = p[0].strip()
        if cmd == "NEW" and len(p) >= 2:
            name = p[1]
            if not _valid_name(name) or name in files:
                out.append("err")
            else:
                files[name] = ""; out.append("ok")
        elif cmd == "APPEND" and len(p) >= 2:
            name = p[1]
            text = line[len("APPEND ")+len(name)+1:] if len(p) >= 2 else ""
            if not _valid_name(name):
                out.append("err")
            else:
                old = files.get(name, "")
                files[name] = old + text + "\n"
                out.append("ok")
        elif cmd == "READ" and len(p) >= 2:
            name = p[1]
            if not _valid_name(name) or name not in files:
                out.append("missing")
            else:
                content = files[name]
                out.append("content:")
                for l in content.splitlines():
                    out.append(l)
        elif cmd == "LIST":
            out.append("files=" + ",".join(sorted(files)))
        elif cmd == "DELETE" and len(p) >= 2:
            name = p[1]
            if name in files:
                del files[name]; out.append("deleted")
            else:
                out.append("missing")
        else:
            out.append("err")
    want_files = {k: v for k, v in files.items()}
    return {"stdout": "\n".join(out) + ("\n" if out else ""), "files": want_files}

def o_T128(case):
    cats = {}
    out = []
    for line in lines_of(case):
        p = line.split()
        if len(p) == 3 and p[0] == "ADD":
            try: amt = int(p[1])
            except Exception: out.append("err"); continue
            cats[p[2]] = cats.get(p[2], 0) + amt
            out.append("ok")
        elif len(p) == 1 and p[0] == "REPORT":
            total = 0
            for k in sorted(cats):
                out.append(f"{k} {cats[k]}"); total += cats[k]
            out.append(f"total={total}")
        elif len(p) == 1 and p[0] == "TOP":
            if not cats: out.append("none")
            else:
                best = min(cats, key=lambda k: (-cats[k], k))
                out.append(f"top={best} {cats[best]}")
        else:
            out.append("err")
    return "\n".join(out) + "\n"

def o_T129(case):
    cards = []
    score = 0
    total = 0
    out = []
    idx = 0
    for line in lines_of(case):
        if line.startswith("Q "):
            body = line[2:]
            if "|" in body:
                q, a = body.split("|", 1)
                cards.append((q, a))
                out.append("ok")
            else:
                out.append("err")
        elif line.startswith("A "):
            ans = line[2:]
            if idx >= len(cards):
                out.append("err")
            else:
                total += 1
                if ans.strip().lower() == cards[idx][1].strip().lower():
                    score += 1; out.append("correct")
                else:
                    out.append(f"wrong {cards[idx][1].strip()}")
                idx += 1
        elif line == "SCORE":
            out.append(f"score={score}/{total}")
        else:
            out.append("err")
    out.append(f"score={score}/{total}")
    return "\n".join(out) + "\n"

def o_T130(case):
    book = {}
    out = []
    for line in lines_of(case):
        p = line.split()
        if len(p) == 3 and p[0] == "ADD":
            book[p[1]] = p[2]; out.append("ok")
        elif len(p) == 2 and p[0] == "GET":
            out.append(book.get(p[1], "missing"))
        elif len(p) == 2 and p[0] == "DEL":
            if p[1] in book: del book[p[1]]; out.append("deleted")
            else: out.append("missing")
        elif len(p) == 1 and p[0] == "LIST":
            out.append("list=" + ",".join(f"{k}:{book[k]}" for k in sorted(book)))
        else:
            out.append("err")
    return "\n".join(out) + "\n"

def o_T131(case):
    inc = 0
    cats = {}
    out = []
    for line in lines_of(case):
        p = line.split()
        if len(p) == 2 and p[0] == "INCOME":
            try: inc += int(p[1]); out.append("ok")
            except Exception: out.append("err")
        elif len(p) == 3 and p[0] == "EXPENSE":
            try: amt = int(p[2])
            except Exception: out.append("err"); continue
            cats[p[1]] = cats.get(p[1], 0) + amt; out.append("ok")
        elif p == ["REPORT"]:
            exp = sum(cats.values())
            for k in sorted(cats): out.append(f"{k}={cats[k]}")
            out.append(f"income={inc} expense={exp} balance={inc-exp}")
        else: out.append("err")
    return "\n".join(out) + "\n"

def o_T132(case):
    lines = lines_of(case)
    if not lines: return "ERR\n"
    try: factor = int(lines[0].strip())
    except Exception: return "ERR\n"
    out = []
    for line in lines[1:]:
        p = line.split()
        if len(p) == 3:
            try: q = int(p[0])
            except Exception: continue
            out.append(f"{q * factor} {p[1]} {p[2]}")
    return ("\n".join(out) + "\n") if out else ""

def o_T133(case):
    habits = {}
    out = []
    for line in lines_of(case):
        p = line.split()
        if len(p) == 2 and p[0] == "HABIT":
            habits.setdefault(p[1], set()); out.append("ok")
        elif len(p) == 3 and p[0] == "MARK":
            try: day = int(p[2])
            except Exception: out.append("err"); continue
            if p[1] not in habits: out.append("err")
            else: habits[p[1]].add(day); out.append("ok")
        elif p == ["REPORT"]:
            for h in sorted(habits):
                days = sorted(habits[h])
                best = 0; cur = 0; prev = None
                for d in days:
                    if prev is not None and d == prev + 1: cur += 1
                    else: cur = 1
                    best = max(best, cur); prev = d
                out.append(f"{h} days={len(days)} streak={best}")
        else: out.append("err")
    return ("\n".join(out) + "\n") if out else ""

def o_T134(case):
    tags = {}
    out = []
    for line in lines_of(case):
        p = line.split()
        if len(p) == 3 and p[0] == "ADD":
            tags.setdefault(p[2], []).append(p[1]); out.append("ok")
        elif len(p) == 2 and p[0] == "GET":
            out.append("urls=" + ",".join(tags.get(p[1], [])))
        elif len(p) == 1 and p[0] == "LIST":
            out.append("tags=" + ",".join(sorted(tags)))
        else: out.append("err")
    return "\n".join(out) + "\n"

def o_T135(case):
    tracks = []
    cur = None
    out = []
    for line in lines_of(case):
        p = line.split(" ", 1)
        cmd = p[0].strip()
        if cmd == "ADD" and len(p) == 2:
            tracks.append(p[1]); out.append("ok")
        elif cmd == "REMOVE" and len(p) == 2:
            try: i = int(p[1]) - 1
            except Exception: out.append("err"); continue
            if 0 <= i < len(tracks): tracks.pop(i); out.append("ok")
            else: out.append("err")
        elif cmd == "PLAY":
            if tracks: cur = 0; out.append(f"playing {tracks[0]}")
            else: out.append("empty")
        elif cmd == "NEXT" and cur is not None:
            if cur + 1 < len(tracks): cur += 1; out.append(f"playing {tracks[cur]}")
            else: out.append("end")
        else: out.append("err")
    return "\n".join(out) + "\n"

def o_T136(case):
    out = []
    for line in lines_of(case):
        pw = line.strip()
        if not pw:
            continue
        has_u = any(c.isupper() for c in pw)
        has_l = any(c.islower() for c in pw)
        has_d = any(c.isdigit() for c in pw)
        has_s = any(not c.isalnum() for c in pw)
        score = sum([len(pw) >= 8, has_u, has_l, has_d, has_s])
        if len(pw) < 8: label = "weak"
        elif score >= 5: label = "strong"
        elif score >= 3: label = "medium"
        else: label = "weak"
        out.append(label)
    return "\n".join(out) + ("\n" if out else "")

def o_T137(case):
    out = []
    for line in lines_of(case):
        p = line.split()
        if len(p) != 3: continue
        try: v = int(p[0])
        except Exception: out.append("err"); continue
        a, b = p[1], p[2]
        if a == "km" and b == "mi": out.append(str(v * 621 // 1000))
        elif a == "mi" and b == "km": out.append(str(v * 1609 // 1000))
        elif a == "c" and b == "f": out.append(str(v * 9 // 5 + 32))
        elif a == "f" and b == "c": out.append(str((v - 32) * 5 // 9))
        elif a == "kg" and b == "lb": out.append(str(v * 2205 // 1000))
        elif a == "lb" and b == "kg": out.append(str(v * 4536 // 10000))
        else: out.append("err")
    return "\n".join(out) + "\n"

def o_T138(case):
    events = []
    for line in lines_of(case):
        p = line.split()
        if len(p) == 3:
            try: events.append((int(p[0]), int(p[1]), p[2]))
            except Exception: pass
    conflicts = []
    for i in range(len(events)):
        for j in range(i + 1, len(events)):
            a, b = events[i], events[j]
            if a[0] < b[1] and b[0] < a[1]:
                conflicts.append(tuple(sorted((a[2], b[2]))))
    out = [f"conflict {x} {y}" for x, y in sorted(set(conflicts))]
    out.append(f"events={len(events)} conflicts={len(conflicts)}")
    return "\n".join(out) + "\n"

def o_T139(case):
    books = {}
    avail = {}
    out = []
    for line in lines_of(case):
        p = line.split()
        if len(p) == 3 and p[0] == "ADD":
            try: c = int(p[2])
            except Exception: out.append("err"); continue
            books[p[1]] = c; avail[p[1]] = c; out.append("ok")
        elif len(p) == 2 and p[0] == "BORROW":
            if p[1] in books and avail[p[1]] > 0: avail[p[1]] -= 1; out.append("ok")
            else: out.append("err")
        elif len(p) == 2 and p[0] == "RETURN":
            if p[1] in books and avail[p[1]] < books[p[1]]: avail[p[1]] += 1; out.append("ok")
            else: out.append("err")
        elif len(p) == 1 and p[0] == "REPORT":
            out.append("stock=" + ",".join(f"{k}:{avail[k]}" for k in sorted(books)))
        else: out.append("err")
    return "\n".join(out) + "\n"

def o_T140(case):
    inv = {}
    out = []
    for line in lines_of(case):
        p = line.split()
        if len(p) == 3 and p[0] in ("RESTOCK", "SHIP"):
            try: q = int(p[2])
            except Exception: out.append("err"); continue
            if p[0] == "RESTOCK": inv[p[1]] = inv.get(p[1], 0) + q; out.append("ok")
            elif inv.get(p[1], 0) >= q: inv[p[1]] = inv.get(p[1], 0) - q; out.append("ok")
            else: out.append("err")
        elif len(p) == 2 and p[0] == "LEVEL":
            out.append(f"{p[1]}={inv.get(p[1], 0)}")
        elif len(p) == 1 and p[0] == "REPORT":
            out.append("inv=" + ",".join(f"{k}:{inv[k]}" for k in sorted(inv)))
        else: out.append("err")
    return "\n".join(out) + "\n"

def o_T141(case):
    lines = lines_of(case)
    if not lines: return "ERR\n"
    try: rows = int(lines[0].strip())
    except Exception: return "ERR\n"
    if rows <= 0: return "ERR\n"
    seats = set()
    out = []
    for line in lines[1:]:
        p = line.split()
        if len(p) == 2 and p[0] == "BOOK":
            if p[1] in seats: out.append("err")
            else: seats.add(p[1]); out.append("ok")
        elif len(p) == 2 and p[0] == "CANCEL":
            if p[1] in seats: seats.remove(p[1]); out.append("ok")
            else: out.append("err")
        elif p == ["STATUS"]:
            out.append(f"booked={len(seats)}")
        else: out.append("err")
    out.append(f"booked={len(seats)}")
    return "\n".join(out) + "\n"

def o_T142(case):
    votes = {}
    out = []
    for line in lines_of(case):
        p = line.split()
        if len(p) == 2 and p[0] == "VOTE":
            votes[p[1]] = votes.get(p[1], 0) + 1; out.append("ok")
        elif p == ["RESULT"]:
            total = sum(votes.values())
            for k in sorted(votes): out.append(f"{k}={votes[k]}")
            out.append(f"total={total}")
        else: out.append("err")
    return "\n".join(out) + "\n"

def o_T143(case):
    open_t = []; done_t = []
    for line in lines_of(case):
        s = line.strip()
        if s.startswith("- [ ] "): open_t.append(s[6:])
        elif s.lower().startswith("- [x] "): done_t.append(s[6:])
    out = [f"open={len(open_t)} done={len(done_t)}"] + open_t
    return "\n".join(out) + "\n"

def o_T144(case):
    sessions = 0; total = 0
    start = None
    out = []
    for line in lines_of(case):
        p = line.split()
        if len(p) == 2 and p[0] == "START":
            try: start = int(p[1])
            except Exception: out.append("err"); continue
            out.append("ok")
        elif p == ["END"]:
            if start is None: out.append("err")
            else: sessions += 1; total += start; start = None; out.append("ok")
        elif p == ["REPORT"]:
            out.append(f"sessions={sessions} total={total}")
        else: out.append("err")
    out.append(f"sessions={sessions} total={total}")
    return "\n".join(out) + "\n"

def o_T145(case):
    lines = lines_of(case)
    if not lines: return "ERR\n"
    try: tax = int(lines[0].strip())
    except Exception: return "ERR\n"
    sub = 0
    for line in lines[1:]:
        p = line.split()
        if len(p) == 3:
            try: sub += int(p[1]) * int(p[2])
            except Exception: pass
    t = (sub * tax + 50) // 100 if sub >= 0 else -(((-sub) * tax + 50) // 100)
    return f"subtotal={sub} tax={t} total={sub+t}\n"

def o_T146(case):
    vol = {}
    for line in lines_of(case):
        p = line.split()
        if len(p) == 5 and p[0] == "EXERCISE":
            try: s, r, w = int(p[2]), int(p[3]), int(p[4])
            except Exception: continue
            vol[p[1]] = vol.get(p[1], 0) + s * r * w
    out = [f"{k}={vol[k]}" for k in sorted(vol)]
    out.append(f"total={sum(vol.values())}")
    return "\n".join(out) + "\n"

def o_T147(case):
    scores = {}
    for line in lines_of(case):
        p = line.split()
        if len(p) == 2:
            try: s = int(p[1])
            except Exception: continue
            scores.setdefault(p[0], []).append(s)
    out = []
    for name in sorted(scores):
        xs = scores[name]
        # average rounded half away from zero to integer
        s = sum(xs); n = len(xs)
        q = (s + n // 2) // n if s >= 0 else -((-s + n // 2) // n)
        out.append(f"{name} count={n} avg={q}")
    out.append(f"students={len(scores)}")
    return "\n".join(out) + "\n"

def o_T148(case):
    counts = {}
    chars = {}
    for line in lines_of(case):
        if ":" not in line: continue
        u, msg = line.split(":", 1)
        u = u.strip(); msg = msg.strip()
        if not u: continue
        counts[u] = counts.get(u, 0) + 1
        chars[u] = chars.get(u, 0) + len(msg)
    out = [f"{u} messages={counts[u]} chars={chars[u]}" for u in sorted(counts)]
    out.append(f"users={len(counts)}")
    return "\n".join(out) + "\n"

def o_T149(case):
    out = []
    for line in lines_of(case):
        path = line.strip()
        if not path: continue
        name = path.split("/")[-1]
        ext = name.rsplit(".", 1)[1].lower() if "." in name else ""
        if ext in ("jpg", "png", "gif"): folder = "images"
        elif ext in ("pdf", "txt", "md"): folder = "docs"
        elif ext in ("slime", "rs", "py"): folder = "code"
        else: folder = "other"
        out.append(f"{path} -> {folder}")
    return "\n".join(out) + "\n"

def o_T150(case):
    data = {}
    for line in lines_of(case):
        p = line.split()
        if len(p) == 3:
            try: t, h = int(p[1]), int(p[2])
            except Exception: continue
            data.setdefault(p[0], []).append((t, h))
    out = []
    for c in sorted(data):
        xs = data[c]
        t = int(sum(x[0] for x in xs) / len(xs))
        h = int(sum(x[1] for x in xs) / len(xs))
        out.append(f"{c} temp={t} humidity={h}")
    out.append(f"cities={len(data)}")
    return "\n".join(out) + "\n"

def o_T151(case):
    rows = [l for l in case["stdin"].splitlines() if l.strip()]
    groups = {}
    for line in rows:
        p = line.split(",")
        if len(p) < 2: continue
        try: amt = int(p[1])
        except Exception: continue
        g = groups.setdefault(p[0], [0, 0])
        g[0] += 1; g[1] += amt
    out = [f"{k} count={groups[k][0]} sum={groups[k][1]}" for k in sorted(groups)]
    out.append(f"groups={len(groups)}")
    return "\n".join(out) + "\n"

def o_T152(case):
    lines = [l for l in case["stdin"].splitlines() if l != ""]
    if len(lines) < 2: return "ERR\n"
    cmd = lines[0].split()
    if len(cmd) != 3: return "ERR\n"
    fcol, fval, cols = cmd
    header = lines[1].split(",")
    if fcol not in header or any(c not in header for c in cols.split(",")):
        return "ERR\n"
    fi = header.index(fcol)
    out_cols = cols.split(",")
    out_idx = [header.index(c) for c in out_cols]
    out = [",".join(out_cols)]
    for line in lines[2:]:
        parts = line.split(",")
        if len(parts) < len(header): parts += [""] * (len(header) - len(parts))
        if parts[fi] == fval:
            out.append(",".join(parts[i] for i in out_idx))
    return "\n".join(out) + "\n"

def o_T153(case):
    vals = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if p:
            try: vals.append(int(p[-1]))
            except Exception: pass
    if not vals: return "count=0\n"
    xs = sorted(vals)
    def pct(q):
        idx = max(0, (len(xs) * q + 99) // 100 - 1)
        return xs[idx]
    return f"count={len(xs)} p50={pct(50)} p90={pct(90)} p99={pct(99)}\n"

def o_T154(case):
    index = {}
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) < 2: continue
        doc = p[0]
        for w in p[1:]:
            index.setdefault(w.lower(), set()).add(doc)
    out = [f"{w}:{','.join(sorted(docs))}" for w, docs in sorted(index.items())]
    out.append(f"terms={len(index)}")
    return "\n".join(out) + "\n"

def o_T155(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: w = int(lines[0].strip())
    except Exception: return "ERR\n"
    if w <= 0: return "ERR\n"
    vals = []
    for line in lines[1:]:
        try: vals.append(int(line.strip()))
        except Exception: pass
    out = []
    for i in range(w - 1, len(vals)):
        s = sum(vals[i - w + 1:i + 1])
        out.append(str(int(s / w)))
    return ("\n".join(out) + "\n") if out else ""

def o_T156(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2: return "ERR\n"
    head = lines[0].split(",")
    cmd = lines[1].split()
    if len(cmd) != 2 or cmd[0] not in head: return "ERR\n"
    col = head.index(cmd[0]); k = int(cmd[1])
    rows = []
    for idx, line in enumerate(lines[2:], 1):
        p = line.split(",")
        if len(p) != len(head): continue
        try: score = int(p[col])
        except Exception: continue
        rows.append((-score, p[0], line))
    rows.sort(key=lambda r: (r[0], r[1]))
    out = [",".join(head)] + [r[2] for r in rows[:max(0, k)]]
    return "\n".join(out) + "\n"

def o_T157(case):
    raw = case["stdin"]
    if "---" not in raw: return "ERR\n"
    left, right = raw.split("---", 1)
    ll = [l for l in left.splitlines() if l.strip()]
    rl = [l for l in right.splitlines() if l.strip()]
    if len(ll) < 2 or len(rl) < 2: return "ERR\n"
    lh, rh = ll[0].split(","), rl[0].split(",")
    lk, rk = lh[-1], rh[0]
    rmap = {}
    for line in rl[1:]:
        p = line.split(",")
        if p: rmap[p[0]] = p[1:]
    out = [",".join(lh + rh[1:])]
    for line in ll[1:]:
        p = line.split(",")
        key = p[-1]
        if key in rmap:
            out.append(",".join(p + rmap[key]))
    return "\n".join(out) + "\n"

def o_T158(case):
    data = collections.defaultdict(lambda: collections.defaultdict(int))
    for line in case["stdin"].splitlines():
        p = line.split(",")
        if len(p) != 3: continue
        try: q = int(p[2])
        except Exception: continue
        data[p[1]][p[0]] += q
    out = []
    for prod in sorted(data):
        regs = data[prod]
        out.append(prod + " " + " ".join(f"{r}={regs[r]}" for r in sorted(regs)))
    return ("\n".join(out) + "\n") if out else ""

def o_T159(case):
    last = {}
    order = []
    for line in case["stdin"].splitlines():
        line = line.strip()
        if not line: continue
        p = line.split(",")
        if not p or not p[0].strip(): continue
        key = p[0].strip()
        if key not in order: order.append(key)
        last[key] = line
    out = [last[k] for k in sorted(last)]
    out.append(f"rows={len(last)}")
    return "\n".join(out) + "\n"

def o_T160(case):
    vals = []
    for tok in case["stdin"].split():
        try: vals.append(int(tok))
        except Exception: pass
    if not vals: return "count=0\n"
    s = sum(vals)
    mean = int(s / len(vals))
    xs = sorted(vals)
    n = len(xs)
    median = xs[n//2] if n % 2 else int((xs[n//2-1] + xs[n//2]) / 2)
    counts = collections.Counter(vals)
    mode = min(counts, key=lambda k: (-counts[k], k))
    return f"count={n} sum={s} mean={mean} median={median} mode={mode} distinct={len(counts)}\n"

def o_T161(case):
    runs = []
    for line in case["stdin"].splitlines():
        p = line.split(",")
        if len(p) != 2: continue
        try: v = int(p[1])
        except Exception: continue
        k = p[0].strip()
        if runs and runs[-1][0] == k: runs[-1][1] += v
        else: runs.append([k, v])
    out = [f"{k}:{v}" for k, v in runs]
    return ("\n".join(out) + "\n") if out else ""

def o_T162(case):
    by_user = collections.defaultdict(list)
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) != 2: continue
        try: t = int(p[1])
        except Exception: continue
        by_user[p[0]].append(t)
    out = []
    for u in sorted(by_user):
        xs = sorted(by_user[u])
        sess = 1; prev = None
        for t in xs:
            if prev is not None and t - prev > 5: sess += 1
            prev = t
        out.append(f"{u} events={len(xs)} sessions={sess}")
    return ("\n".join(out) + "\n") if out else ""

def o_T163(case):
    groups = collections.defaultdict(list)
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) != 2: continue
        try: s = int(p[1])
        except Exception: continue
        groups[p[0]].append(s)
    out = []
    for g in sorted(groups):
        xs = sorted(groups[g], reverse=True)
        ranks = {}
        for i, v in enumerate(xs):
            if v not in ranks: ranks[v] = i + 1
        for v in sorted(groups[g], reverse=True):
            out.append(f"{g} rank={ranks[v]} score={v}")
    return ("\n".join(out) + "\n") if out else ""

def o_T164(case):
    lines = [l for l in case["stdin"].splitlines() if l.strip()]
    if len(lines) < 2: return "ERR\n"
    head = lines[0].split(",")
    data = []
    for line in lines[1:]:
        p = line.split(",")
        if len(p) != len(head): continue
        data.append(p)
    sums = [0] * len(head); cnts = [0] * len(head)
    for row in data:
        for i, v in enumerate(row):
            if v.strip() != "":
                try: sums[i] += int(v.strip()); cnts[i] += 1
                except Exception: pass
    means = [int(sums[i] / cnts[i]) if cnts[i] else 0 for i in range(len(head))]
    out = [",".join(head)]
    for row in data:
        new = []
        for i, v in enumerate(row):
            new.append(v.strip() if v.strip() != "" else str(means[i]))
        out.append(",".join(new))
    return "\n".join(out) + "\n"

def o_T165(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: w = int(lines[0].strip())
    except Exception: return "ERR\n"
    if w <= 0: return "ERR\n"
    sums = collections.defaultdict(lambda: collections.defaultdict(int))
    for line in lines[1:]:
        p = line.split()
        if len(p) != 3: continue
        try: t = int(p[0]); v = int(p[2])
        except Exception: continue
        sums[(t // w) * w][p[1]] += v
    out = []
    for b in sorted(sums):
        parts = [f"{k}={sums[b][k]}" for k in sorted(sums[b])]
        out.append(f"bucket {b} " + " ".join(parts))
    return ("\n".join(out) + "\n") if out else ""

def o_T166(case):
    raw = case["stdin"]
    if "---" not in raw: return "ERR\n"
    left, right = raw.split("---", 1)
    def nums(s):
        out = []
        for t in s.split():
            try: out.append(int(t))
            except Exception: pass
        return sorted(out)
    merged = sorted(nums(left) + nums(right))
    return ",".join(str(x) for x in merged) + "\n"

def o_T167(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: r, c = map(int, lines[0].split())
    except Exception: return "ERR\n"
    if len(lines) < 1 + r: return "ERR\n"
    g = [[int(x) for x in lines[1+i].split()] for i in range(r)]
    if any(len(row) != c for row in g): return "ERR\n"
    out = [" ".join(str(g[i][j]) for i in range(r)) for j in range(c)]
    return "\n".join(out) + "\n"

def o_T168(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: alpha = int(lines[0].strip())
    except Exception: return "ERR\n"
    if not (0 <= alpha <= 100): return "ERR\n"
    e = None
    out = []
    for line in lines[1:]:
        t = line.strip()
        if not t: continue
        try: x = int(t)
        except Exception: continue
        if e is None: e = x
        else: e = int((alpha * x + (100 - alpha) * e) / 100)
        out.append(str(e))
    return ("\n".join(out) + "\n") if out else ""

def o_T169(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2: return "ERR\n"
    try: n = int(lines[0].strip())
    except Exception: return "ERR\n"
    if n <= 0: return "ERR\n"
    words = lines[1].lower().replace(".", "").replace(",", "").split()
    counts = collections.Counter()
    for i in range(len(words) - n + 1):
        counts[" ".join(words[i:i+n])] += 1
    out = [f"{g} {counts[g]}" for g in sorted(counts)]
    return ("\n".join(out) + "\n") if out else ""

def o_T170(case):
    lines = [l for l in case["stdin"].splitlines() if l.strip()]
    if not lines: return "ERR\n"
    head = lines[0].split(",")
    bad = 0; rows = 0
    for line in lines[1:]:
        rows += 1
        if len(line.split(",")) != len(head): bad += 1
    out = [f"columns={len(head)} rows={rows} malformed={bad}"]
    for i, h in enumerate(head):
        out.append(f"col {i} {h.strip()}")
    return "\n".join(out) + "\n"

def o_T171(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: w = int(lines[0].strip())
    except Exception: return "ERR\n"
    if w <= 0: return "ERR\n"
    buckets = collections.Counter()
    for line in lines[1:]:
        t = line.strip()
        if not t: continue
        try: v = int(t)
        except Exception: continue
        buckets[(v // w) * w] += 1
    out = [f"{k}:{buckets[k]}" for k in sorted(buckets)]
    return ("\n".join(out) + "\n") if out else ""

def o_T172(case):
    raw = case["stdin"]
    if "---" not in raw: return "ERR\n"
    left, right = raw.split("---", 1)
    def parse(block):
        d = {}
        for line in block.splitlines():
            if "=" in line:
                k, v = line.split("=", 1)
                d[k.strip()] = v.strip()
        return d
    a = parse(left); b = parse(right)
    out = []
    for k in sorted(set(a) | set(b)):
        if k not in a: out.append(f"added {k}={b[k]}")
        elif k not in b: out.append(f"removed {k}={a[k]}")
        elif a[k] != b[k]: out.append(f"changed {k}: {a[k]} -> {b[k]}")
    out.append(f"added={len(set(b)-set(a))} removed={len(set(a)-set(b))} changed={sum(1 for k in a if k in b and a[k]!=b[k])}")
    return "\n".join(out) + "\n"

def o_T173(case):
    rows = []
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) != 3: continue
        try: rows.append((int(p[0]), int(p[1]), int(p[2]), line.strip()))
        except Exception: pass
    rows.sort(key=lambda r: (r[0], -r[1], r[2]))
    return ("\n".join(r[3] for r in rows) + "\n") if rows else ""

def o_T174(case):
    counts = {}
    for line in case["stdin"].splitlines():
        s = line.strip()
        if "@" not in s: continue
        dom = s.rsplit("@", 1)[1].strip().lower()
        if dom: counts[dom] = counts.get(dom, 0) + 1
    out = [f"{d} {counts[d]}" for d in sorted(counts)]
    return ("\n".join(out) + "\n") if out else ""

def o_T175(case):
    lines = [l for l in case["stdin"].splitlines() if l.strip()]
    if len(lines) < 2: return "ERR\n"
    head = lines[0].split(",")
    nc = len(head)
    stats = [[0, 0, None, None] for _ in range(nc)]
    for line in lines[1:]:
        p = line.split(",")
        if len(p) != nc: continue
        for i, v in enumerate(p):
            t = v.strip()
            stats[i][0] += 1
            if t == "": stats[i][1] += 1
            else:
                try: n = int(t)
                except Exception: continue
                stats[i][2] = n if stats[i][2] is None else min(stats[i][2], n)
                stats[i][3] = n if stats[i][3] is None else max(stats[i][3], n)
    out = []
    for i, h in enumerate(head):
        cnt, empty, mn, mx = stats[i]
        out.append(f"{h.strip()} count={cnt} empty={empty} min={0 if mn is None else mn} max={0 if mx is None else mx}")
    return "\n".join(out) + "\n"

def o_T176(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: r1, c1 = map(int, lines[0].split())
    except Exception: return "ERR\n"
    if len(lines) < 1 + r1 + 1: return "ERR\n"
    a = [[int(x) for x in lines[1+i].split()] for i in range(r1)]
    if any(len(row) != c1 for row in a): return "ERR\n"
    try: r2, c2 = map(int, lines[1+r1].split())
    except Exception: return "ERR\n"
    if len(lines) < 2 + r1 + r2 or r2 != c1: return "ERR\n"
    b = [[int(x) for x in lines[2+r1+i].split()] for i in range(r2)]
    if any(len(row) != c2 for row in b): return "ERR\n"
    out = []
    for i in range(r1):
        out.append(" ".join(str(sum(a[i][k] * b[k][j] for k in range(c1))) for j in range(c2)))
    return "\n".join(out) + "\n"

def o_T177(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: n = int(lines[0].strip())
    except Exception: return "ERR\n"
    if n < 2 or len(lines) < 1 + n: return "ERR\n"
    xs = []
    ys = []
    for i in range(n):
        p = lines[1+i].split()
        if len(p) != 2: return "ERR\n"
        try: x, y = int(p[0]), int(p[1])
        except Exception: return "ERR\n"
        xs.append(x); ys.append(y)
    sx = sum(xs); sy = sum(ys); sxx = sum(x*x for x in xs); sxy = sum(x*y for x, y in zip(xs, ys))
    den = n * sxx - sx * sx
    if den == 0: return "ERR\n"
    slope = (n * sxy - sx * sy) / den
    inter = (sy - slope * sx) / n
    return f"slope={slope:.4f} intercept={inter:.4f}\n"

def o_T178(case):
    vals = []
    for tok in case["stdin"].split():
        try: vals.append(int(tok))
        except Exception: return "ERR\n"
    if len(vals) != 9: return "ERR\n"
    a, b, c, d, e, f, g, h, i = vals
    det = a*(e*i - f*h) - b*(d*i - f*g) + c*(d*h - e*g)
    return f"{det}\n"

def o_T179(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 3: return "ERR\n"
    try: k = int(lines[0].strip())
    except Exception: return "ERR\n"
    if k <= 0: return "ERR\n"
    pts = []
    for line in lines[1:-1]:
        p = line.split()
        if len(p) != 3: continue
        try: pts.append((int(p[0]), int(p[1]), p[2]))
        except Exception: pass
    q = lines[-1].split()
    if len(q) != 2 or not pts: return "ERR\n"
    try: qx, qy = int(q[0]), int(q[1])
    except Exception: return "ERR\n"
    scored = sorted([((x-qx)**2 + (y-qy)**2, label, idx) for idx, (x, y, label) in enumerate(pts)])
    near = scored[:min(k, len(scored))]
    counts = {}
    for d, lab, idx in near:
        counts[lab] = counts.get(lab, 0) + 1
    best = min(counts, key=lambda lab: (-counts[lab], lab))
    return f"predicted={best}\n"

def o_T180(case):
    p = case["stdin"].split()
    if len(p) != 6: return "ERR\n"
    try: a, b, c, d, e, f = [int(x) for x in p]
    except Exception: return "ERR\n"
    det = a*d - b*c
    if det == 0: return "no_solution\n"
    x = (e*d - b*f) / det
    y = (a*f - e*c) / det
    return f"x={x:.2f} y={y:.2f}\n"

def o_T181(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 3: return "ERR\n"
    try: k = int(lines[0].strip())
    except Exception: return "ERR\n"
    if k <= 0: return "ERR\n"
    try: cents = [int(x) for x in lines[1].split()]
    except Exception: return "ERR\n"
    if len(cents) != k: return "ERR\n"
    try: pts = [int(x) for x in lines[2].split()]
    except Exception: return "ERR\n"
    if not pts: return "ERR\n"
    sums = [0] * k; cnts = [0] * k
    for p in pts:
        best = min(range(k), key=lambda i: (abs(p - cents[i]), i))
        sums[best] += p; cnts[best] += 1
    new = []
    for i in range(k):
        new.append(int(sums[i] / cnts[i]) if cnts[i] else cents[i])
    out = [f"centroid {i}={new[i]} count={cnts[i]}" for i in range(k)]
    return "\n".join(out) + "\n"

def o_T182(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: epochs = int(lines[0].strip())
    except Exception: return "ERR\n"
    data = []
    for line in lines[1:]:
        p = line.split()
        if len(p) == 3:
            try: data.append((int(p[0]), int(p[1]), int(p[2])))
            except Exception: pass
    if not data or epochs < 0: return "ERR\n"
    w1 = w2 = b = 0
    for _ in range(epochs):
        for x1, x2, y in data:
            pred = 1 if w1*x1 + w2*x2 + b > 0 else 0
            err = y - pred
            w1 += err * x1; w2 += err * x2; b += err
    correct = sum(1 for x1, x2, y in data if (1 if w1*x1 + w2*x2 + b > 0 else 0) == y)
    return f"w1={w1} w2={w2} b={b} correct={correct}/{len(data)}\n"

def o_T183(case):
    lines = case["stdin"].splitlines()
    if "---" not in lines: return "ERR\n"
    sep = lines.index("---")
    query = lines[0].split() if lines else []
    docs = lines[sep+1:]
    class_docs = {}
    class_words = {}
    vocab = set()
    for line in docs:
        p = line.split()
        if len(p) < 2: continue
        lab = p[0]
        class_docs[lab] = class_docs.get(lab, 0) + 1
        wc = class_words.setdefault(lab, {})
        for w in p[1:]:
            wc[w] = wc.get(w, 0) + 1
            vocab.add(w)
    if not class_docs: return "ERR\n"
    scores = {}
    for lab in class_docs:
        score = class_docs[lab]
        for w in query:
            score *= class_words.get(lab, {}).get(w, 0) + 1
        scores[lab] = score
    best = min(scores, key=lambda lab: (-scores[lab], lab))
    return f"class={best}\n"

def o_T184(case):
    trans = {}
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) == 2:
            trans.setdefault(p[0], {})
            trans[p[0]][p[1]] = trans[p[0]].get(p[1], 0) + 1
    out = []
    for s in sorted(trans):
        nxt = trans[s]
        best = min(nxt, key=lambda n: (-nxt[n], n))
        out.append(f"{s}->{best} count={nxt[best]}")
    return ("\n".join(out) + "\n") if out else ""

def o_T185(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2: return "ERR\n"
    try: n = int(lines[0].strip())
    except Exception: return "ERR\n"
    if n <= 0: return "ERR\n"
    xs = []; ys = []
    for i in range(n):
        p = lines[1+i].split()
        if len(p) != 2: return "ERR\n"
        try: xs.append(float(p[0])); ys.append(float(p[1]))
        except Exception: return "ERR\n"
    lr = 0.1
    gw = 0.0; gb = 0.0
    for x, y in zip(xs, ys):
        pred = 0.0
        err = pred - y
        gw += err * x; gb += err
    w = 0.0 - lr * (2.0 / n) * gw
    b = 0.0 - lr * (2.0 / n) * gb
    return f"w={w:.4f} b={b:.4f}\n"

def o_T186(case):
    p = case["stdin"].split()
    if len(p) != 4: return "ERR\n"
    try: a, b, c, d = [float(int(x)) for x in p]
    except Exception: return "ERR\n"
    x, y = 1.0, 0.0
    for _ in range(3):
        nx = a*x + b*y; ny = c*x + d*y
        m = max(abs(nx), abs(ny))
        if m == 0: return "ERR\n"
        x, y = nx/m, ny/m
    return f"v=({x:.4f},{y:.4f})\n"

def o_T187(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2: return "ERR\n"
    try: n = int(lines[0].strip())
    except Exception: return "ERR\n"
    if n not in (2, 4): return "ERR\n"
    try: xs = [int(v) for v in lines[1].split()]
    except Exception: return "ERR\n"
    if len(xs) != n: return "ERR\n"
    out = []
    for k in range(n):
        re = sum(xs[t] * math.cos(2*math.pi*k*t/n) for t in range(n))
        im = sum(-xs[t] * math.sin(2*math.pi*k*t/n) for t in range(n))
        mag = math.sqrt(re*re + im*im)
        out.append(f"k={k} mag={mag:.2f}")
    return "\n".join(out) + "\n"

def o_T188(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 3: return "ERR\n"
    try: n, m = map(int, lines[0].split())
    except Exception: return "ERR\n"
    try: a = [int(x) for x in lines[1].split()]
    except Exception: return "ERR\n"
    try: k = [int(x) for x in lines[2].split()]
    except Exception: return "ERR\n"
    if len(a) != n or len(k) != m or n < m or m <= 0: return "ERR\n"
    out = [str(sum(a[i+j] * k[j] for j in range(m))) for i in range(n - m + 1)]
    return " ".join(out) + "\n"

def o_T189(case):
    rows = case["stdin"].splitlines()
    if len(rows) != 5: return "ERR\n"
    g = []
    for r in rows:
        p = r.split()
        if len(p) != 5: return "ERR\n"
        try: g.append([int(x) for x in p])
        except Exception: return "ERR\n"
    out = []
    for i in range(3):
        line = []
        for j in range(3):
            s = sum(g[i+di][j+dj] for di in range(3) for dj in range(3))
            line.append(str(s // 9))
        out.append(" ".join(line))
    return "\n".join(out) + "\n"

def o_T190(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: kp, ki, kd = [int(x) for x in lines[0].split()]
    except Exception: return "ERR\n"
    integ = 0; prev = 0; out = []
    for line in lines[1:]:
        p = line.split()
        if len(p) != 2: continue
        try: sp, mv = int(p[0]), int(p[1])
        except Exception: continue
        e = sp - mv
        integ += e
        u = kp * e + ki * integ + kd * (e - prev)
        prev = e
        out.append(f"u={u}")
    out.append(f"integral={integ}")
    return "\n".join(out) + "\n"

def o_T191(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2: return "ERR\n"
    try:
        p0 = lines[0].split()
        x, p, q, r = [float(v) for v in p0]
    except Exception: return "ERR\n"
    xs = []
    for line in lines[1:]:
        t = line.strip()
        if not t: continue
        try: xs.append(float(t))
        except Exception: return "ERR\n"
    for z in xs:
        p = p + q
        k = p / (p + r)
        x = x + k * (z - x)
        p = (1.0 - k) * p
    return f"x={x:.4f} p={p:.4f}\n"

def o_T192(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 1: return "ERR\n"
    try: svc = int(lines[0].strip())
    except Exception: return "ERR\n"
    if svc <= 0: return "ERR\n"
    arrivals = []
    for line in lines[1:]:
        t = line.strip()
        if t:
            try: arrivals.append(int(t))
            except Exception: pass
    now = 0; max_wait = 0; last = 0; served = 0
    for a in arrivals:
        start = max(a, now)
        wait = start - a
        max_wait = max(max_wait, wait)
        now = start + svc
        last = now
        served += 1
    return f"served={served} max_wait={max_wait} last_finish={last}\n"

def o_T193(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2: return "ERR\n"
    try: seed = int(lines[0].strip()); n = int(lines[1].strip())
    except Exception: return "ERR\n"
    if n <= 0: return "ERR\n"
    s = seed & 0xFFFFFFFF
    if s == 0: s = 0x6D2B79F5
    def nxt():
        nonlocal s
        x = s
        x ^= (x << 13) & 0xFFFFFFFF
        x ^= x >> 17
        x ^= (x << 5) & 0xFFFFFFFF
        s = x & 0xFFFFFFFF
        return s
    hits = 0
    for _ in range(n):
        x = nxt() % 1000; y = nxt() % 1000
        if x*x + y*y <= 1000000:
            hits += 1
    ppm = hits * 4 * 1000000 // n
    return f"hits={hits} estimate_ppm={ppm}\n"

def o_T194(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2: return "ERR\n"
    try: cs = [int(x) for x in lines[0].split()]
    except Exception: return "ERR\n"
    try: x = int(lines[1].strip())
    except Exception: return "ERR\n"
    if not cs: return "ERR\n"
    val = 0
    for c in cs:
        val = val * x + c
    return f"{val}\n"

def o_T195(case):
    p = case["stdin"].split()
    if len(p) != 3: return "ERR\n"
    try: a, b, n = [int(x) for x in p]
    except Exception: return "ERR\n"
    if n <= 0: return "ERR\n"
    def f(x): return x * x
    num = f(a) + f(b)
    for i in range(1, n):
        x = a + (b - a) * i // n
        num += 2 * f(x)
    # This defines sample points by integer division; keep exact matching formula in slime
    # integral_scaled = num * (b-a) * 1000 / (2*n)
    scaled = (num * (b - a) * 1000 + n) // (2 * n) if b >= a else -(((-num) * (b - a) * 1000 + n) // (2 * n))
    sign = "-" if scaled < 0 else ""
    aa = abs(scaled)
    return f"integral={sign}{aa // 1000}.{aa % 1000:03d}\n"

def o_T196(case):
    t = case["stdin"].strip()
    try: n = int(t)
    except Exception: return "ERR\n"
    if n < 0: return "ERR\n"
    x = n
    if n == 0: return "0\n"
    while True:
        y = (x + n // x) // 2
        if y >= x: break
        x = y
    return f"{x}\n"

def o_T197(case):
    lines = case["stdin"].splitlines()
    if not lines: return "ERR\n"
    try: n = int(lines[0].strip())
    except Exception: return "ERR\n"
    if n <= 0 or len(lines) < 1 + n: return "ERR\n"
    xs = []; ys = []
    for i in range(n):
        p = lines[1+i].split()
        if len(p) != 2: return "ERR\n"
        try: xs.append(int(p[0])); ys.append(int(p[1]))
        except Exception: return "ERR\n"
    sx, sy = sum(xs), sum(ys)
    sxx = sum(x*x for x in xs); sxy = sum(x*y for x, y in zip(xs, ys))
    return f"sxx_n={n*sxx-sx*sx} sxy_n={n*sxy-sx*sy}\n"

def o_T198(case):
    vals = []
    for tok in case["stdin"].split():
        try: vals.append(int(tok))
        except Exception: pass
    if not vals: return "ERR\n"
    best = max(range(len(vals)), key=lambda i: (vals[i], -i))
    return f"argmax={best} max={vals[best]}\n"

def o_T199(case):
    lines = case["stdin"].splitlines()
    if len(lines) < 2: return "ERR\n"
    p = lines[0].split()
    if len(p) != 2: return "ERR\n"
    try: h, t = int(p[0]), int(p[1])
    except Exception: return "ERR\n"
    if h < 0 or t < 0 or h + t <= 0: return "ERR\n"
    obs = lines[1].strip()
    for ch in obs:
        if ch == "H": h += 1
        elif ch == "T": t += 1
        elif ch == " ": continue
        else: return "ERR\n"
    ppm = h * 1000000 // (h + t)
    return f"heads={h} tails={t} posterior_ppm={ppm}\n"

def o_T200(case):
    tp = tn = fp = fn = 0
    for line in case["stdin"].splitlines():
        p = line.split()
        if len(p) != 2: continue
        try: pred, lab = int(p[0]), int(p[1])
        except Exception: continue
        if pred not in (0, 1) or lab not in (0, 1): continue
        if pred == 1 and lab == 1: tp += 1
        elif pred == 0 and lab == 0: tn += 1
        elif pred == 1 and lab == 0: fp += 1
        else: fn += 1
    total = tp + tn + fp + fn
    acc = (tp + tn) * 1000000 // total if total else 0
    prec = tp * 1000000 // (tp + fp) if tp + fp else 0
    rec = tp * 1000000 // (tp + fn) if tp + fn else 0
    return f"tp={tp} tn={tn} fp={fp} fn={fn} accuracy_ppm={acc} precision_ppm={prec} recall_ppm={rec}\n"

ORACLES = {
    "T001": o_T001,
    "T002": o_T002,
    "T003": o_T003,
    "T004": o_T004,
    "T005": o_T005,
    "T006": o_T006,
    "T007": o_T007,
    "T008": o_T008,
    "T009": o_T009,
    "T010": o_T010,
    "T011": o_T011,
    "T012": o_T012,
    "T013": o_T013,
    "T014": o_T014,
    "T015": o_T015,
    "T016": o_T016,
    "T017": o_T017,
    "T018": o_T018,
    "T019": o_T019,
    "T020": o_T020,
    "T021": o_T021,
    "T022": o_T022,
    "T023": o_T023,
    "T024": o_T024,
    "T025": o_T025,
    "T026": o_T026,
    "T027": o_T027,
    "T028": o_T028,
    "T029": o_T029,
    "T030": o_T030,
    "T031": o_T031,
    "T032": o_T032,
    "T033": o_T033,
    "T034": o_T034,
    "T035": o_T035,
    "T036": o_T036,
    "T037": o_T037,
    "T038": o_T038,
    "T039": o_T039,
    "T040": o_T040,
    "T041": o_T041,
    "T042": o_T042,
    "T043": o_T043,
    "T044": o_T044,
    "T045": o_T045,
    "T046": o_T046,
    "T047": o_T047,
    "T048": o_T048,
    "T049": o_T049,
    "T050": o_T050,
    "T051": o_T051,
    "T052": o_T052,
    "T053": o_T053,
    "T054": o_T054,
    "T055": o_T055,
    "T056": o_T056,
    "T057": o_T057,
    "T058": o_T058,
    "T059": o_T059,
    "T060": o_T060,
    "T061": o_T061,
    "T062": o_T062,
    "T063": o_T063,
    "T064": o_T064,
    "T065": o_T065,
    "T066": o_T066,
    "T067": o_T067,
    "T068": o_T068,
    "T069": o_T069,
    "T070": o_T070,
    "T071": o_T071,
    "T072": o_T072,
    "T073": o_T073,
    "T074": o_T074,
    "T075": o_T075,
    "T076": o_T076,
    "T077": o_T077,
    "T078": o_T078,
    "T079": o_T079,
    "T080": o_T080,
    "T081": o_T081,
    "T082": o_T082,
    "T083": o_T083,
    "T084": o_T084,
    "T085": o_T085,
    "T086": o_T086,
    "T087": o_T087,
    "T088": o_T088,
    "T089": o_T089,
    "T090": o_T090,
    "T091": o_T091,
    "T092": o_T092,
    "T093": o_T093,
    "T094": o_T094,
    "T095": o_T095,
    "T096": o_T096,
    "T097": o_T097,
    "T098": o_T098,
    "T099": o_T099,
    "T100": o_T100,
    "T101": o_T101,
    "T102": o_T102,
    "T103": o_T103,
    "T104": o_T104,
    "T105": o_T105,
    "T106": o_T106,
    "T107": o_T107,
    "T108": o_T108,
    "T109": o_T109,
    "T110": o_T110,
    "T111": o_T111,
    "T112": o_T112,
    "T113": o_T113,
    "T114": o_T114,
    "T115": o_T115,
    "T116": o_T116,
    "T117": o_T117,
    "T118": o_T118,
    "T119": o_T119,
    "T120": o_T120,
    "T121": o_T121,
    "T122": o_T122,
    "T123": o_T123,
    "T124": o_T124,
    "T125": o_T125,
    "T126": o_T126,
    "T127": o_T127,
    "T128": o_T128,
    "T129": o_T129,
    "T130": o_T130,
    "T131": o_T131,
    "T132": o_T132,
    "T133": o_T133,
    "T134": o_T134,
    "T135": o_T135,
    "T136": o_T136,
    "T137": o_T137,
    "T138": o_T138,
    "T139": o_T139,
    "T140": o_T140,
    "T141": o_T141,
    "T142": o_T142,
    "T143": o_T143,
    "T144": o_T144,
    "T145": o_T145,
    "T146": o_T146,
    "T147": o_T147,
    "T148": o_T148,
    "T149": o_T149,
    "T150": o_T150,
    "T151": o_T151,
    "T152": o_T152,
    "T153": o_T153,
    "T154": o_T154,
    "T155": o_T155,
    "T156": o_T156,
    "T157": o_T157,
    "T158": o_T158,
    "T159": o_T159,
    "T160": o_T160,
    "T161": o_T161,
    "T162": o_T162,
    "T163": o_T163,
    "T164": o_T164,
    "T165": o_T165,
    "T166": o_T166,
    "T167": o_T167,
    "T168": o_T168,
    "T169": o_T169,
    "T170": o_T170,
    "T171": o_T171,
    "T172": o_T172,
    "T173": o_T173,
    "T174": o_T174,
    "T175": o_T175,
    "T176": o_T176,
    "T177": o_T177,
    "T178": o_T178,
    "T179": o_T179,
    "T180": o_T180,
    "T181": o_T181,
    "T182": o_T182,
    "T183": o_T183,
    "T184": o_T184,
    "T185": o_T185,
    "T186": o_T186,
    "T187": o_T187,
    "T188": o_T188,
    "T189": o_T189,
    "T190": o_T190,
    "T191": o_T191,
    "T192": o_T192,
    "T193": o_T193,
    "T194": o_T194,
    "T195": o_T195,
    "T196": o_T196,
    "T197": o_T197,
    "T198": o_T198,
    "T199": o_T199,
    "T200": o_T200,
}
