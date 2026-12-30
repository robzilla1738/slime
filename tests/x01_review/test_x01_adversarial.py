"""Blind adversarial review suite for X01 (slimegrep, slimejq, slimecsv).

Run on Linux with:
  python3 -u -B tests/x01_review/test_x01_adversarial.py \
    --slimegrep <bin> --slimejq <bin> --slimecsv <bin>
"""
import argparse
import csv
import io
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time


def run(cmd, data=b"", timeout=20, env=None, stderr_fd=subprocess.PIPE):
    return subprocess.run(
        [str(x) for x in cmd],
        input=data,
        stdout=subprocess.PIPE,
        stderr=stderr_fd,
        timeout=timeout,
        env=env,
    )


def assert_eq(label, got, exp):
    if got != exp:
        raise AssertionError(f"{label}:\n  GOT: {got!r}\n  EXP: {exp!r}")


def read_rss_hwm(pid):
    try:
        text = Path(f"/proc/{pid}/status").read_text()
    except OSError:
        return None, None
    rss = hwm = None
    for line in text.splitlines():
        if line.startswith("VmRSS:"):
            rss = int(line.split()[1])
        elif line.startswith("VmHWM:"):
            hwm = int(line.split()[1])
    return rss, hwm


def test_epipe(label, cmd, header, row, repeats=20000, read_lines=1, expect_output=True, trailer=b""):
    proc = subprocess.Popen(
        [str(x) for x in cmd],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    stop = threading.Event()

    def writer():
        try:
            if header:
                proc.stdin.write(header)
            chunk = row * 256
            for _ in range(max(1, repeats // 256)):
                if stop.is_set():
                    break
                proc.stdin.write(chunk)
                proc.stdin.flush()
            if trailer:
                proc.stdin.write(trailer)
            proc.stdin.close()
        except (BrokenPipeError, OSError):
            pass

    t = threading.Thread(target=writer, daemon=True)
    t.start()
    lines = [proc.stdout.readline() for _ in range(read_lines)] if expect_output else []
    proc.stdout.close()
    err = proc.stderr.read()
    rc = proc.wait(timeout=15)
    stop.set()
    t.join(timeout=5)
    if expect_output:
        assert lines[0], f"{label}: empty first line"
    assert rc == 0 and err == b"", f"{label}: rc={rc} stderr={err!r}"


def test_dev_full(label, cmd, data):
    if not Path("/dev/full").exists():
        return
    with open("/dev/full", "wb") as sink:
        r = subprocess.run(
            [str(x) for x in cmd],
            input=data,
            stdout=sink,
            stderr=subprocess.PIPE,
            timeout=10,
        )
    assert r.returncode == 2, f"{label} /dev/full: expected exit 2, got {r.returncode}, stderr={r.stderr!r}"


def test_closed_stderr(label, cmd, data, expected_rc):
    r_fd, w_fd = os.pipe()
    os.close(r_fd)
    try:
        r = subprocess.run(
            [str(x) for x in cmd],
            input=data,
            stdout=subprocess.PIPE,
            stderr=w_fd,
            timeout=10,
        )
    finally:
        os.close(w_fd)
    assert r.returncode == expected_rc, f"{label} closed stderr: got {r.returncode}, exp {expected_rc}"


def stream_rss_check(label, cmd, header, block, total_bytes, sample_step=128 * 1024 * 1024, expect_rc=0):
    proc = subprocess.Popen(
        [str(x) for x in cmd],
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    sent = [0]
    samples = []
    done = threading.Event()

    def sampler():
        target = sample_step
        while not done.is_set():
            if sent[0] >= target:
                rss, hwm = read_rss_hwm(proc.pid)
                if rss is not None:
                    samples.append((sent[0], rss, hwm))
                target += sample_step
            time.sleep(0.005)

    t = threading.Thread(target=sampler, daemon=True)
    t0 = time.perf_counter()
    t.start()
    try:
        if header:
            proc.stdin.write(header)
            sent[0] += len(header)
        while sent[0] < total_bytes:
            proc.stdin.write(block)
            sent[0] += len(block)
        proc.stdin.close()
    except (BrokenPipeError, OSError):
        pass
    rss_end, hwm_end = read_rss_hwm(proc.pid)
    done.set()
    t.join(timeout=5)
    err = proc.stderr.read()
    rc = proc.wait(timeout=30)
    dt = time.perf_counter() - t0
    assert rc == expect_rc, f"{label}: rc={rc} stderr={err!r}"
    vals = [s[1] for s in samples]
    growth = (max(vals) - min(vals)) if len(vals) >= 2 else 0
    return {
        "label": label,
        "bytes": sent[0],
        "elapsed_s": round(dt, 3),
        "samples_kib": vals,
        "growth_kib": growth,
        "end_hwm_kib": hwm_end or (max(s[2] for s in samples if s[2] is not None) if samples else None),
    }


def check_slimegrep(sg, findings):
    rg = shutil.which("rg")
    grep = shutil.which("grep")
    c_env = dict(os.environ, LC_ALL="C")

    # 1. Pipes, /dev/full, closed stderr
    test_epipe("sg EPIPE -n", [sg, "-n", "hit", "-"], b"", b"hit 0123456789abcdef\n")
    test_epipe("sg EPIPE -v", [sg, "-v", "nope", "-"], b"", b"keep 0123456789abcdef\n")
    test_epipe("sg EPIPE -q", [sg, "-q", "hit", "-"], b"", b"hit 0123456789abcdef\n", expect_output=False)
    test_dev_full("sg", [sg, "hit", "-"], b"hit\n")
    test_closed_stderr("sg missing", [sg, "hit", "/nonexistent_x01_review_path"], b"", 2)

    # 1b. Check -l EPIPE across 200 files
    with tempfile.TemporaryDirectory() as tmp:
        files = []
        for i in range(200):
            fp = Path(tmp) / f"f{i:03d}.txt"
            fp.write_bytes(b"hit\n")
            files.append(fp)
        p = subprocess.Popen([str(sg), "-l", "hit", *map(str, files)], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        first = p.stdout.readline()
        p.stdout.close()
        err = p.stderr.read()
        rc = p.wait(timeout=10)
        if not first or rc != 0 or err != b"":
            findings.append(f"slimegrep -l EPIPE: first={first!r} rc={rc} err={err!r}")

    # 2. Differential vs rg -a and LC_ALL=C grep -E on nasty binary, UTF-8, anchors, icase, invert, empty
    blob = (
        b"\n"
        b"alpha\n"
        b"ALPHA\n"
        b"a\x00alpha\x00BETA\n"
        b"\xff\xfe\x80\xc0\xaf\xed\xa0\x80hit\n"
        b"\xc3\xa9cafe\n"
        b"\xc3\x89CAFE\n"
        b"zz:a\n"
        b"zz:A\n"
        b"a:b:c\n"
        b"abxcbd\n"
        b"x:yax:y\n"
        b"b:d\n"
        b"b:c\n"
        b"special .^$*+?()[]{}|\\ end\n"
        b"cr\rinside\n"
        b"unterminated_ALPHA"
    )
    cases = [
        (["-n", "alpha"], ["-a", "-n", "alpha"], ["-E", "-n", "alpha"]),
        (["-n", "-i", "alpha"], ["-a", "-n", "-i", "--no-unicode", "alpha"], ["-E", "-n", "-i", "alpha"]),
        (["-n", "-v", "alpha"], ["-a", "-n", "-v", "alpha"], ["-E", "-n", "-v", "alpha"]),
        (["-n", "-i", "[^a]"], ["-a", "-n", "-i", "--no-unicode", "[^a]"], ["-E", "-n", "-i", "[^a]"]),
        (["-n", "-i", "[^a-z]"], ["-a", "-n", "-i", "--no-unicode", "[^a-z]"], ["-E", "-n", "-i", "[^a-z]"]),
        (["-n", "-i", "[Z-a]"], ["-a", "-n", "-i", "--no-unicode", "[Z-a]"], ["-E", "-n", "-i", "[Z-a]"]),
        (["-n", "-i", ".*:a"], ["-a", "-n", "-i", "--no-unicode", ".*:a"], ["-E", "-n", "-i", ".*:a"]),
        (["-n", "^.*:a$"], ["-a", "-n", "^.*:a$"], ["-E", "-n", "^.*:a$"]),
        (["-n", "a.*:b:c"], ["-a", "-n", "a.*:b:c"], ["-E", "-n", "a.*:b:c"]),
        (["-n", "a.*b(c|d)"], ["-a", "-n", "a.*b(c|d)"], ["-E", "-n", "a.*b(c|d)"]),
        (["-n", "a.*x:y"], ["-a", "-n", "a.*x:y"], ["-E", "-n", "a.*x:y"]),
        (["-n", "^$"], ["-a", "-n", "^$"], ["-E", "-n", "^$"]),
        (["-n", "^"], ["-a", "-n", "^"], ["-E", "-n", "^"]),
        (["-n", "$"], ["-a", "-n", "$"], ["-E", "-n", "$"]),
        (["-n", "a*"], ["-a", "-n", "a*"], ["-E", "-n", "a*"]),
        (["-n", "()"], ["-a", "-n", "()"], ["-E", "-n", "()"]),
        (["-n", "|a"], ["-a", "-n", "|a"], ["-E", "-n", "|a"]),
        (["-n", "a|"], ["-a", "-n", "a|"], ["-E", "-n", "a|"]),
        (["-n", "-F", ".^$*+?()[]{}|\\"], ["-a", "-n", "-F", ".^$*+?()[]{}|\\"], ["-F", "-n", ".^$*+?()[]{}|\\"]),
        (["-n", "-i", "-F", "ALPHA"], ["-a", "-n", "-i", "--no-unicode", "-F", "ALPHA"], ["-F", "-n", "-i", "ALPHA"]),
        (["-n", ""], ["-a", "-n", ""], ["-E", "-n", ""]),
        (["-n", "-v", ""], ["-a", "-n", "-v", ""], ["-E", "-n", "-v", ""]),
        (["-n", "-i", "a{1}"], ["-a", "-n", "-i", "--no-unicode", "a{1}"], ["-E", "-n", "-i", "a{1}"]),
        (["-n", "a"], ["-a", "-n", "a"], ["-E", "-n", "a"]),
        (["-n", "-i", "\xc3\xa9cafe"], ["-a", "-n", "-i", "--no-unicode", "\xc3\xa9cafe"], None),
    ]
    for sg_args, rg_args, g_args in cases:
        got = run([sg, *sg_args, "-"], blob)
        if rg and "\xc3" not in " ".join(sg_args):
            exp = run([rg, "--no-config", "--color=never", *rg_args], blob)
            if got.returncode != exp.returncode or got.stdout != exp.stdout:
                findings.append(f"slimegrep vs rg mismatch {sg_args}: got=({got.returncode}, {got.stdout[:120]!r}) exp=({exp.returncode}, {exp.stdout[:120]!r})")
        if grep and g_args is not None and sg_args != ["-n", "-i", "[Z-a]"]:
            exp_g = run([grep, "-a", *g_args], blob, env=c_env)
            if got.returncode != exp_g.returncode or got.stdout != exp_g.stdout:
                findings.append(f"slimegrep vs grep mismatch {sg_args}: got=({got.returncode}, {got.stdout[:120]!r}) exp=({exp_g.returncode}, {exp_g.stdout[:120]!r})")

    # 3. Empty input, exact boundary lengths (131071/131072/131073, 65536, 1.5 MiB)
    for args, rc in [(["a"], 1), (["-v", "a"], 1), ([""], 1), (["-v", ""], 1), (["^$"], 1)]:
        r = run([sg, *args, "-"], b"")
        assert_eq(f"sg empty {args}", (r.returncode, r.stdout), (rc, b""))

    for sz in (65511, 65512, 65513, 65535, 65536, 65537, 131071, 131072, 131073, 1500000):
        for tail_nl in (b"\n", b""):
            line = b"x" * sz + b"NEEDLE" + tail_nl
            payload = b"first\n" + line + (b"last\n" if tail_nl else b"")
            r = run([sg, "-n", "NEEDLE", "-"], payload)
            assert_eq(f"sg sz={sz} nl={bool(tail_nl)} lit", (r.returncode, r.stdout), (0, b"2:" + b"x" * sz + b"NEEDLE\n"))
            r2 = run([sg, "-n", "NEEDLE$", "-"], payload)
            assert_eq(f"sg sz={sz} nl={bool(tail_nl)} end$", (r2.returncode, r2.stdout), (0, b"2:" + b"x" * sz + b"NEEDLE\n"))
            r3 = run([sg, "-n", "-v", "NEEDLE", "-"], payload)
            exp3 = b"1:first\n3:last\n" if tail_nl else b"1:first\n"
            assert_eq(f"sg sz={sz} nl={bool(tail_nl)} -v", (r3.returncode, r3.stdout), (0, exp3))

    # 4. Exact 8191 / 8192 NUL boundary in directory traversal + -j4 EPIPE orphan check + long path > 4072
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "nul8191").write_bytes(b"a" * 8191 + b"\x00hit\n")
        (root / "nul8192").write_bytes(b"a" * 8192 + b"\x00hit\n")
        r = run([sg, "-j1", "-l", "hit", root])
        got_names = sorted(Path(p).name for p in r.stdout.decode().splitlines())
        assert_eq("sg NUL 8191 vs 8192", (r.returncode, got_names), (0, ["nul8192"]))
        # Explicit binary file must be searched
        r_exp = run([sg, "-n", "hit", root / "nul8191"])
        assert_eq("sg explicit binary", r_exp.returncode, 0)

        # -j4 EPIPE with many directories
        big = root / "big"
        big.mkdir()
        for i in range(60):
            d = big / f"d{i:02d}"
            d.mkdir()
            (d / "f.txt").write_bytes(b"hit\n" * 200)
        p = subprocess.Popen([str(sg), "-j4", "-c", "hit", str(big)], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        first = p.stdout.readline()
        p.stdout.close()
        err = p.stderr.read()
        rc = p.wait(timeout=10)
        assert first and rc == 0 and err == b"", f"sg -j4 EPIPE: first={first!r} rc={rc} err={err!r}"
        # Check no leftover slimegrep workers referencing big
        time.sleep(0.1)
        ps = run(["pgrep", "-f", str(big)]).stdout.strip()
        if ps:
            findings.append(f"slimegrep -j4 EPIPE left orphan pids: {ps!r}")

        # -q with missing file + matching file vs rg / grep
        f_ok = big / "d00" / "f.txt"
        missing = root / "does_not_exist"
        r_sg = run([sg, "-q", "hit", missing, f_ok])
        if rg:
            r_rg = run([rg, "--no-config", "-q", "hit", missing, f_ok])
            if r_sg.returncode != r_rg.returncode:
                findings.append(f"slimegrep -q missing+hit rc={r_sg.returncode} vs rg rc={r_rg.returncode}")
        if grep:
            r_g = run([grep, "-q", "hit", missing, f_ok])
            if r_sg.returncode != r_g.returncode:
                findings.append(f"slimegrep -q missing+hit rc={r_sg.returncode} vs grep rc={r_g.returncode}")

        # -j4 path > 4072 bytes (check PIPE_BUF atomicity / no garbled lines)
        deep = root / "deep"
        deep.mkdir()
        try:
            cur = deep
            while len(str(cur)) < 3800:
                nxt = cur / ("x" * 180)
                nxt.mkdir(parents=True)
                cur = nxt
            for k in range(8):
                d = deep / f"p{k}"
                d.mkdir(exist_ok=True)
                sub = d
                while len(str(sub)) < 4075:
                    sub = sub / ("y" * 20)
                    sub.mkdir(exist_ok=True)
                fp = sub / "f.txt"
                if len(str(fp)) <= 4095:
                    fp.write_bytes(b"hit\n")
            r_long = run([sg, "-j4", "-c", "hit", deep])
            for line in r_long.stdout.splitlines():
                if not line.endswith(b":1"):
                    findings.append(f"slimegrep -j4 >4072B PIPE_BUF garbled count line: {line[:80]!r}")
                    break
        except OSError:
            pass

        # -l -h vs rg / grep
        r_lh = run([sg, "-l", "-h", "hit", f_ok])
        assert_eq("sg -l -h", (r_lh.returncode, r_lh.stdout), (0, f"{f_ok}\n".encode()))

    # 5. Regex limits & invalid patterns & flags
    for pat in ("a{64}",):
        r = run([sg, pat, "-"], b"a" * 64 + b"\n")
        assert_eq(f"sg {pat}", r.returncode, 0)
    for pat in ("a{65}", "a{0}", "a{9999999999999999999999999}", "a\nb", "[a", "(^a)", "a(b$)", "a|b$", "^a|b", "\\n"):
        r = run([sg, pat, "-"], b"a\n")
        assert r.returncode == 2 and r.stderr, f"sg bad pat {pat!r}: rc={r.returncode} err={r.stderr!r}"
    for bad_args in (["-j0", "a", "-"], ["-j10", "a", "-"], ["-j", "10", "a", "-"], ["-Z", "a", "-"]):
        r = run([sg, *bad_args], b"a\n")
        assert r.returncode == 2 and r.stderr, f"sg bad args {bad_args}: rc={r.returncode}"
    assert run([sg, "--", "-pat", "-"], b"-pat\n").returncode == 0
    assert run([sg, "-", "-"], b"-\n").returncode == 0
    assert run([sg, "-H", "a", "-"], b"a\n").stdout == b"<stdin>:a\n"
    assert run([sg, "-l", "a", "-"], b"a\n").stdout == b"<stdin>\n"
    assert run([sg, "--version"]).stdout == b"slimegrep 0.1.0\n"
    assert run([sg, "a" * 4095, "-"], b"a" * 4095 + b"\n").returncode == 0
    assert run([sg, "a" * 4096, "-"], b"a\n").returncode == 2

    # 6. Streaming RSS check (~512 MiB)
    block = (b"2026-12-30 INFO svc-01 ms=10 ok\n" * 63 + b"2026-12-30 WARN svc-12 ms=945 hit\n") * 64
    return [
        stream_rss_check("sg_lit_512m", [sg, "-F", "-c", "ms=945", "-"], b"", block, 512 * 1024 * 1024),
        stream_rss_check("sg_re_512m", [sg, "-c", "svc-(0[0-9]|1[0-5]).*ms=[89][0-9]{2}", "-"], b"", block, 512 * 1024 * 1024),
    ]


def check_slimejq(sj, findings):
    jq = shutil.which("jq")

    # 1. Pipes, /dev/full, closed stderr
    test_epipe("sj EPIPE .level", [sj, "-c", ".level", "-"], b"", b'{"level":"warn","msg":"0123456789abcdef"}\n')
    test_epipe("sj EPIPE .[]", [sj, "-c", ".[]", "-"], b"[", b'{"a":1,"b":"0123456789abcdef"},', repeats=4000, trailer=b'{"a":2}]')
    test_dev_full("sj", [sj, "-c", ".", "-"], b"{}\n")
    test_closed_stderr("sj bad json", [sj, "-c", ".", "-"], b"{bad", 4)

    # 2. Strict RFC 8259 malformed JSON MUST exit 4 (never 5); type errors exit 5.
    strict_bad_json = [
        (b'{"a":1,}', "-c", "."), (b'[1,]', "-c", "."), (b'[1,,2]', "-c", "."),
        (b'[', "-c", "."), (b'{', "-c", "."), (b'"unclosed', "-c", "."),
        (br'"\q"', "-c", "."), (br'"\x41"', "-c", "."), (br'"\u123"', "-c", "."),
        (br'"\uD800"', "-c", "."), (br'"\uDC00"', "-c", "."),
        (br'"\uD800\u0041"', "-c", "."), (br'"\uD800\uD800"', "-c", "."),
        (b'"\x00"', "-c", "."), (b'"\x01"', "-c", "."), (b'"\x1f"', "-c", "."),
        (b'"\xff"', "-c", "."), (b'"\xc0\xaf"', "-c", "."),
        (b'"\xed\xa0\x80"', "-c", "."), (b'"\xf4\x90\x80\x80"', "-c", "."),
        (b'\xef\xbb\xbf{}', "-c", "."), (b'01', "-c", "."), (b'-01', "-c", "."),
        (b'1.', "-c", "."), (b'1e', "-c", "."), (b'1e+', "-c", "."),
        (b'+1', "-c", "."), (b'.5', "-c", "."), (b'1.5.2', "-c", "."),
        (b'{"a":1}x', "-c", "."), (b'123\x00', "-c", "."), (b'{}\x00', "-c", "."),
        (b'[]x', "-c", ".[]"), (b'[] truex', "-c", ".[]"), (b'[] nan', "-c", ".[]"),
        (b'[] falsehood', "-c", ".[]"), (b'[] 1x', "-c", ".[]"), (b'[] -x', "-c", ".[]"),
        (b'[] "unclosed', "-c", ".[]"), (b'123x', "-c", ".[]"), (b'truex', "-c", ".[]"),
        (b'nan', "-c", ".[]"), (b'nul', "-c", ".[]"),
    ]
    for data, flag, filt in strict_bad_json:
        got = run([sj, flag, filt, "-"], data)
        if got.returncode != 4:
            findings.append(f"slimejq invalid JSON {data!r} ({filt}): got rc={got.returncode} err={got.stderr.strip()!r} (expected 4)")
    for data, flag, filt in [(b'[] 3', "-c", ".[]"), (b'[] null', "-c", ".[]"), (b'123', "-c", ".[]"), (b'true', "-c", ".[]"), (b'[1,2]', "-c", ".id")]:
        got = run([sj, flag, filt, "-"], data)
        if got.returncode != 5:
            findings.append(f"slimejq type error {data!r} ({filt}): got rc={got.returncode} err={got.stderr.strip()!r} (expected 5)")

    # 2b. Fatal JSON error after buffered valid rows with closed stdout must not print stderr AND exit 0
    p_mask = subprocess.Popen([str(sj), "-c", ".", "-"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    row_m = b'{"id":1,"msg":"' + b"x" * 100 + b'"}\n'
    p_mask.stdin.write(row_m * 1000 + b"{bad")
    p_mask.stdin.close()
    _ = p_mask.stdout.readline()
    p_mask.stdout.close()
    err_m = p_mask.stderr.read()
    rc_m = p_mask.wait(timeout=10)
    if rc_m == 0 and err_m:
        findings.append(f"slimejq closed stdout masked JSON error rc=4 to rc=0 while writing stderr={err_m!r}")

    # 3. Valid Unicode, escapes, \u0000, \u007f, surrogate pairs, escaped keys, numbers, -e, -n
    valid_cases = [
        (["-r", "."], br'"\uD83D\uDE00"', (0, b"\xf0\x9f\x98\x80\n")),
        (["-r", "."], br'"a\u0000b"', (0, b"a\x00b\n")),
        (["-c", "."], br'"\u007f"', (0, b'"\\u007f"\n')),
        (["-c", "."], br'"\u0000"', (0, b'"\\u0000"\n')),
        (["-c", ".a"], br'{"\u0061":1}', (0, b"1\n")),
        (["-c", "{a, b: .a}"], br'{"\u0061":1}', (0, b'{"a":1,"b":1}\n')),
        (["-c", "{}"], br'{"a":1}', (0, b"{}\n")),
        (["-c", 'select(.a == "x") | .a'], br'{"a":"\u0078"}', (0, b'"x"\n')),
        (["-c", "select(.a == 1) | .a"], b'{"a":1.0}\n{"a":10e-1}\n{"a":1e0}\n{"a":0}\n', (0, b"1.0\n10e-1\n1e0\n")),
        (["-c", "select(.a == 0) | .a"], b'{"a":-0}\n{"a":-0.0}\n{"a":0.0e999999999999}\n', (0, b"-0\n-0.0\n0.0e999999999999\n")),
        (["-c", "select(.a < 1e99999999999999999999) | .a"], b'{"a":1e99999999999999999998}\n{"a":2e99999999999999999999}\n', (0, b"1e99999999999999999998\n")),
        (["-c", "select(.a < -1e-1000000) | .a"], b'{"a":-1e-999999}\n{"a":-1e-1000001}\n', (0, b"-1e-999999\n")),
        (["-c", "select(.a < 1) | .a"], b'{"a":null}\n{"a":false}\n{"a":true}\n{"a":0}\n{"a":1}\n{"a":"s"}\n{"a":[]}\n{"a":{}}\n', (0, b"null\nfalse\ntrue\n0\n")),
        (["-c", ".[]"], b'{"k1":1,"k2":2}', (0, b"1\n2\n")),
        (["-c", ".[]"], b'[]', (0, b"")),
        (["-c", ".[]"], b'{}', (0, b"")),
        (["-c", "."], b'"" ""', (0, b'""\n""\n')),
        (["-c", "."], b'', (0, b"")),
        (["-c", "-e", "."], b'true\nfalse', (1, b"true\nfalse\n")),
        (["-c", "-e", "."], b'false\ntrue', (0, b"false\ntrue\n")),
        (["-c", "-e", "."], b'null', (1, b"null\n")),
        (["-c", "-e", "."], b'0', (0, b"0\n")),
        (["-c", "-e", "."], b'""', (0, b'""\n')),
        (["-c", "-e", "."], b'[]', (0, b"[]\n")),
        (["-c", "-e", "."], b'{}', (0, b"{}\n")),
        (["-c", "-e", "."], b'', (4, b"")),
        (["-c", "-e", "select(.x == 1)"], b'{"x":2}', (4, b"")),
        (["-c", "-e", "{a: .missing}"], b'{}', (0, b'{"a":null}\n')),
        (["-n", "-c", "."], b'', (0, b"null\n")),
        (["-n", "-c", "{a: .x}"], b'', (0, b'{"a":null}\n')),
        (["-n", "-e", "-c", "."], b'', (1, b"null\n")),
    ]
    for args, data, exp in valid_cases:
        got = run([sj, *args], data)
        if (got.returncode, got.stdout) != exp:
            findings.append(f"slimejq mismatch {args} on {data!r}: got=({got.returncode}, {got.stdout!r}) exp={exp!r}")

    # 4. Depth 128 ok, 129/1000/5000 fail cleanly with exit 4 (no crash/SIGSEGV)
    assert run([sj, "-c", ".", "-"], b"[" * 128 + b"0" + b"]" * 128).returncode == 0
    assert run([sj, "-c", ".", "-"], b'{"a":' * 128 + b"0" + b"}" * 128).returncode == 0
    for d in (129, 1000, 5000):
        r = run([sj, "-c", ".", "-"], b"[" * d + b"0" + b"]" * d)
        if r.returncode != 4:
            findings.append(f"slimejq depth={d} rc={r.returncode} (expected 4)")

    # 5. Chunk boundary split tests around 256 KiB (number spelling preserved per README)
    for pad in range(262135, 262150):
        data = b'{"x":1,"p":"' + b"a" * (pad - 14) + b'"}\n' + br'{"s":"\uD83D\uDE00","n":-123.45e-6}' + b"\n"
        got = run([sj, "-c", "{s, n}", "-"], data)
        assert_eq(f"sj split pad={pad}", (got.returncode, got.stdout), (0, b'{"s":null,"n":null}\n{"s":"\xf0\x9f\x98\x80","n":-123.45e-6}\n'))

    # 6. Multi-file error precedence vs jq
    with tempfile.TemporaryDirectory() as tmp:
        badf = Path(tmp) / "bad.json"
        badf.write_bytes(b"{bad")
        miss = Path(tmp) / "missing.json"
        for order in ([badf, miss], [miss, badf]):
            got = run([sj, "-c", ".", *order])
            if jq:
                exp = run([jq, "-c", ".", *order])
                if got.returncode != exp.returncode:
                    findings.append(f"slimejq multi-file rc mismatch {[p.name for p in order]}: got={got.returncode} vs jq={exp.returncode}")

    # 7. Filter length limit & -n file rejection & --version & --
    r_et = run([sj, "-c", "-e", ".", "-"], b"true\n{bad")
    if r_et.returncode != 4:
        findings.append(f"slimejq -e true+badjson: rc={r_et.returncode} (expected 4)")
    assert run([sj, "--version"]).stdout == b"slimejq 0.1.0\n"
    assert run([sj, "-n", ".", "/dev/null"]).returncode == 2
    assert run([sj, "--", "-" + "a" * 8191, "-"], b"{}").returncode == 3
    assert_eq("sj 8192B dash filter without --", run([sj, "-" + "a" * 8191, "-"], b"{}").returncode, 2)
    # Valid 8191-byte filter (padded with spaces)
    r_8191 = run([sj, "-c", " " * 8190 + ".", "-"], b"{}\n")
    assert_eq("sj 8191B valid filter", (r_8191.returncode, r_8191.stdout), (0, b"{}\n"))

    # 8. Streaming RSS checks (512 MiB NDJSON + 80 MiB .[] array)
    nd_block = (
        b'{"id":1,"level":"info","status":200,"ms":12}\n' * 31
        + b'{"id":2,"level":"error","status":503,"ms":912}\n'
    ) * 64
    arr_elem = b'{"id":2,"status":503,"msg":"payload-0123456789abcdef"},'
    arr_hdr = b"["
    r1 = stream_rss_check("sj_ndjson_512m", [sj, "-c", "select(.status >= 500) | {id, level, ms}"], b"", nd_block, 512 * 1024 * 1024)

    # Stream 80 MiB valid JSON array
    proc = subprocess.Popen(
        [str(sj), "-r", ".[] | select(.status >= 500) | .id"],
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    arr_chunk = arr_elem * 1024
    written = 0
    samples = []
    target = 16 * 1024 * 1024
    t0 = time.perf_counter()
    proc.stdin.write(arr_hdr)
    written += 1
    while written < 80 * 1024 * 1024:
        proc.stdin.write(arr_chunk)
        written += len(arr_chunk)
        if written >= target:
            rss, hwm = read_rss_hwm(proc.pid)
            if rss is not None:
                samples.append(rss)
            target += 16 * 1024 * 1024
    proc.stdin.write(b'{"id":9,"status":503,"msg":"end"}]')
    proc.stdin.close()
    err = proc.stderr.read()
    rc = proc.wait(timeout=30)
    assert rc == 0 and err == b"", f"sj 80M array: rc={rc} err={err!r}"
    r2 = {
        "label": "sj_array_80m",
        "bytes": written,
        "elapsed_s": round(time.perf_counter() - t0, 3),
        "samples_kib": samples,
        "growth_kib": (max(samples) - min(samples)) if len(samples) >= 2 else 0,
    }
    return [r1, r2]


def check_slimecsv(sc, findings):
    # 1. Pipes, /dev/full, closed stderr
    test_epipe("sc EPIPE filter", [sc, "filter", "k", "hit"], b"k,v\n", b"hit,0123456789abcdef\n")
    test_dev_full("sc", [sc, "count"], b"a\n1\n")
    test_closed_stderr("sc bad csv", [sc, "count"], b"a,b\n1\n", 4)

    # 2. Subcommand --help checks (README claims "--help (top-level or right after the command name) exits 0")
    for cmd in (["--help"], ["count", "--help"], ["sum", "--help"], ["group", "--help"], ["filter", "--help"], ["group-sum", "--help"]):
        r = run([sc, *cmd], b"")
        if r.returncode != 0 or b"slimecsv" not in r.stdout:
            findings.append(f"slimecsv {' '.join(cmd)} failed README contract: rc={r.returncode} stdout={r.stdout!r} stderr={r.stderr!r}")

    # 3. Differential vs Python csv on nasty quoting, multiline, CRLF, bare CR inside quotes, empty fields
    sample = (
        'id,k,v,note\r\n'
        '1,"","10","line1\nline2\r\nline3"\r\n'
        '2,"a""b","-10","bare\rcr_inside"\r\n'
        '3,"a,b","0",""""""""""\r\n'
        '4,plain,"9223372036854775807","ok"\r\n'
        '5,plain,"-9223372036854775808","ok"\r\n'
        '6,"a""b","5","no_trailing_nl"'
    ).encode()
    reader = list(csv.reader(io.StringIO(sample.decode(), newline="")))
    assert_eq("sc count complex", run([sc, "count"], sample).stdout, f"{len(reader) - 1}\n".encode())
    assert_eq("sc sum complex", run([sc, "sum", "v"], sample).stdout, b"4\n")
    assert_eq("sc filter empty", run([sc, "filter", "k", ""], sample).stdout, b'id,k,v,note\n1,"","10","line1\nline2\r\nline3"\n')
    assert_eq("sc filter quote", run([sc, "filter", "k", 'a"b'], sample).stdout, b'id,k,v,note\n2,"a""b","-10","bare\rcr_inside"\n6,"a""b","5","no_trailing_nl"\n')
    # Check group key quoting with embedded quotes
    r_grp = run([sc, "group-sum", "k", "v"], sample)
    exp_grp = b'key,count,total\n"",1,10\n"a""b",2,-5\n"a,b",1,0\n"plain",2,-1\n'
    if r_grp.returncode != 0 or r_grp.stdout != exp_grp:
        findings.append(f"slimecsv group-sum quoted key mismatch: got=({r_grp.returncode}, {r_grp.stdout!r}) exp={exp_grp!r}")

    # 4. Partial filter flush across > 64 KiB + < 64 KiB tail before error
    big_rows = (b"hit," + b"x" * 100 + b"\n") * 700  # ~73.5 KiB (> 64 KiB)
    r_flush = run([sc, "filter", "k", "hit"], b"k,v\n" + big_rows + b"bad_row_only_one_col\n")
    assert_eq("sc partial >64K flush", (r_flush.returncode, r_flush.stdout), (4, b"k,v\n" + big_rows))

    # 5. EOF without LF at 63/64/65/262143/262144/262145 byte boundaries
    for total in (63, 64, 65, 262143, 262144, 262145):
        data = b"a,b\n1," + b"x" * (total - 6)
        assert len(data) == total
        assert_eq(f"sc eof len={total}", run([sc, "count"], data).stdout, b"1\n")

    # 6. Blank lines, header-only, bare CR, unclosed quotes, numeric edge cases
    assert_eq("sc 1-col blanks", run([sc, "count"], b"a\n\n\n").stdout, b"2\n")
    assert_eq("sc 2-col blank err", run([sc, "count"], b"a,b\n\n").returncode, 4)
    assert_eq("sc header only", run([sc, "count"], b"a,b").stdout, b"0\n")
    assert_eq("sc header only crlf", run([sc, "sum", "a"], b"a,b\r\n").stdout, b"0\n")
    assert_eq("sc bare cr outside", run([sc, "count"], b"a,b\n1,2\r").returncode, 4)
    assert_eq("sc space int", run([sc, "sum", "a"], b"a\n 1\n").returncode, 5)
    assert_eq("sc trail space int", run([sc, "sum", "a"], b"a\n1 \n").returncode, 5)
    assert_eq("sc exp int", run([sc, "sum", "a"], b"a\n1e2\n").returncode, 5)
    assert_eq("sc nul int", run([sc, "sum", "a"], b"a\n\x00\n").returncode, 5)
    assert_eq("sc bad utf8 int", run([sc, "sum", "a"], b"a\n\xff\n").returncode, 5)
    assert_eq("sc nul other col", run([sc, "filter", "k", "hit"], b"k,v\nhit,a\x00b\n").stdout, b"k,v\nhit,a\x00b\n")
    assert_eq("sc nul match col", run([sc, "filter", "k", "hit"], b"k,v\nhit\x00,1\n").stdout, b"k,v\n")
    assert_eq("sc invalid utf8 grp", run([sc, "group", "k"], b"k\n\xff\xfe\n\xc0\xaf\n\xff\xfe\n").stdout, b'key,count\n"\xff\xfe",2\n"\xc0\xaf",1\n')
    assert_eq("sc quoted hdr+match", run([sc, "filter", 'a"b', 'x"y'], b'"a""b",v\n"x""y",1\n').stdout, b'"a""b",v\n"x""y",1\n')
    assert_eq("sc max-1+1 ok", run([sc, "sum", "a"], b"a\n9223372036854775807\n-1\n1\n").stdout, b"9223372036854775807\n")
    assert_eq("sc min+1-1 ok", run([sc, "sum", "a"], b"a\n-9223372036854775808\n1\n-1\n").stdout, b"-9223372036854775808\n")
    assert_eq("sc --version", run([sc, "--version"]).stdout, b"slimecsv 0.1.0\n")

    # 7. Quoted multiline crossing 256 KiB boundary
    ml = b'k,v\n"a\n' + (b"x" * 100000 + b"\n") * 3 + b'b",1\n"a\n' + (b"x" * 100000 + b"\n") * 3 + b'b",2\n'
    assert_eq("sc >256K multiline count", run([sc, "count"], ml).stdout, b"2\n")
    assert_eq("sc >256K multiline sum", run([sc, "sum", "v"], ml).stdout, b"3\n")

    # 8. Streaming RSS check (512 MiB)
    hdr = b"id,level,ms,msg\n"
    block = (b'1,INFO,12,"ok,done"\n' * 15 + b'2,ERROR,912,"upstream ""timeout"""\n') * 128
    return [
        stream_rss_check("sc_count_512m", [sc, "count"], hdr, block, 512 * 1024 * 1024),
        stream_rss_check("sc_grpsum_512m", [sc, "group-sum", "level", "ms"], hdr, block, 512 * 1024 * 1024),
    ]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--slimegrep", required=True)
    ap.add_argument("--slimejq", required=True)
    ap.add_argument("--slimecsv", required=True)
    args = ap.parse_args()

    findings = []
    rss = []
    for name, fn in [("slimegrep", lambda: check_slimegrep(args.slimegrep, findings)),
                     ("slimejq", lambda: check_slimejq(args.slimejq, findings)),
                     ("slimecsv", lambda: check_slimecsv(args.slimecsv, findings))]:
        try:
            rss.extend(fn())
        except Exception as exc:
            findings.append(f"{name} EXCEPTION: {type(exc).__name__}: {exc}")

    print(json.dumps({"rss": rss, "findings": findings}, indent=2))
    if findings:
        sys.exit(1)


if __name__ == "__main__":
    main()
