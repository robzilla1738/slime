"""Time framed didChange and full-text didSave separately in resident Slime LSP processes."""
import argparse
import asyncio
from contextlib import AsyncExitStack, asynccontextmanager
from hashlib import sha256
import json
from pathlib import Path
import platform
from statistics import median
from time import perf_counter_ns


URI = "untitled:freight.slime"
WARMUPS = 2
ROUNDS = 8
PROBE = "pub fn fare() -> i32 { "


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def fixture(lines):
    legs = [f"""// coût du trajet {i}
fn leg_{i}(weight: i32, miles: i32) -> i32 {{
    let rate = {i % 23 + 1}i32
    let distance = miles * rate
    let handling = weight * 3i32
    let freight = distance + handling
    let insurance = freight / 20i32
    let tax = freight / 10i32
    freight + insurance + tax
}}""" for i in range(lines // 10)]
    # Replace the first comment with one extra function at the end.
    prefix = "\n".join(legs).split("\n", 1)[1] + "\n" + PROBE
    assert prefix.count("\n") == lines - 1
    return [prefix + value + " }\n" for value in ("7i32", "true")]


def frame(method, params, request_id=None):
    message = {"jsonrpc": "2.0", "method": method, "params": params}
    if request_id is not None:
        message["id"] = request_id
    body = json.dumps(message, ensure_ascii=False, separators=(",", ":")).encode()
    return f"Content-Length: {len(body)}\r\n\r\n".encode() + body


async def exchange(server, packet):
    start = perf_counter_ns()
    server.stdin.write(packet)
    await server.stdin.drain()
    header = await server.stdout.readuntil(b"\r\n\r\n")
    fields = dict(line.split(b":", 1) for line in header.strip().lower().split(b"\r\n"))
    length = int(fields[b"content-length"])
    assert 0 < length <= 16 * 1024 * 1024
    response = json.loads(await server.stdout.readexactly(length))
    return response, perf_counter_ns() - start


@asynccontextmanager
async def session(compiler):
    server = await asyncio.create_subprocess_exec(
        compiler, "lsp", stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE)
    try:
        init, _ = await exchange(server, frame("initialize", {"capabilities": {}}, 1))
        assert init["id"] == 1 and init["result"]["capabilities"]["textDocumentSync"] == 2
        server.stdin.write(frame("initialized", {}))
        await server.stdin.drain()
        yield server
        end, _ = await exchange(server, frame("shutdown", None, 2))
        assert end == {"jsonrpc": "2.0", "result": None, "id": 2}
        server.stdin.write(frame("exit", None))
        await server.stdin.drain()
        assert await server.wait() == 0
    finally:
        if server.returncode is None:
            server.kill()
            await server.wait()


def diagnostics(version, location, broken):
    errors = [{"code": "E0301", "severity": 1, "source": "slime", "range": location,
               "message": "type mismatch: expected `i32`, found `bool`"}] if broken else []
    return {"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
            "params": {"uri": URI, "version": version, "diagnostics": errors}}


async def compare(lines, compilers):
    clean, broken = fixture(lines)
    location = {key: {"line": lines - 1, "character": len(PROBE) + delta}
                for key, delta in [("start", 0), ("end", 4)]}
    opened = frame("textDocument/didOpen", {"textDocument": {
        "uri": URI, "version": 1, "languageId": "slime", "text": clean}})
    saves = [frame("textDocument/didSave", {"textDocument": {"uri": URI}, "text": text})
             for text in (clean, broken)]
    samples = []
    async with AsyncExitStack() as stack:
        servers = {}
        for name, compiler in compilers.items():
            server = await stack.enter_async_context(session(compiler))
            reply, _ = await exchange(server, opened)
            assert reply == diagnostics(1, location, False), reply
            servers[name] = server
        for i in range(WARMUPS + ROUNDS):
            version = i + 2
            error = i % 2 == 0
            change = frame("textDocument/didChange", {
                "textDocument": {"uri": URI, "version": version},
                "contentChanges": [{"range": location, "text": "true" if error else "7i32"}]})
            expected = diagnostics(version, location, error)
            # Balance first position independently for errors and repairs.
            order = list(servers) if (i // 2) % 2 == 0 else list(reversed(servers))
            sample = {"version": version, "warmup": i < WARMUPS, "error": error, "order": order}
            for name in order:
                changed, change_ns = await exchange(servers[name], change)
                assert changed == expected, changed
                saved, save_ns = await exchange(servers[name], saves[error])
                assert saved == expected, saved
                sample[name] = {"change_ns": change_ns, "save_ns": save_ns}
            samples.append(sample)
        for server in servers.values():
            delayed, _ = await exchange(server, saves[1])
            assert delayed == diagnostics(version, location, False), delayed
    medians = {name: {key.removesuffix("_ns"): median(s[name][key] for s in samples[WARMUPS:]) / 1e6
                      for key in ("change_ns", "save_ns")} for name in servers}
    return {"lines": lines, "save_frame_bytes": len(saves[0]),
            "save_sha256": [sha256(packet).hexdigest() for packet in saves],
            "median_ms": medians, "samples": samples}


async def main():
    if not __debug__:
        raise RuntimeError("run with assertions enabled to validate LSP replies")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    args = parser.parse_args()
    compilers = {"before": args.before.resolve(), "after": args.after.resolve()}
    hashes = {name: digest(path) for name, path in compilers.items()}
    assert hashes["before"] != hashes["after"]
    driver = digest(Path(__file__))
    results = []
    for lines in [1000, 2500, 5000, 10000, 25000, 50000, 100000]:
        active = compilers if lines <= 5000 else {"after": compilers["after"]}
        results.append(await asyncio.wait_for(compare(lines, active), timeout=120))
    assert hashes == {name: digest(path) for name, path in compilers.items()}
    assert driver == digest(Path(__file__))
    print(json.dumps({"host": platform.platform(), "driver": driver,
                      "compilers": hashes, "warmups": WARMUPS, "rounds": ROUNDS,
                      "results": results}, indent=2))


if __name__ == "__main__":
    asyncio.run(main())
