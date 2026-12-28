"""Replay distinct source edits across cold CLI, persistent MCP and navigation."""
import argparse
from contextlib import contextmanager
from hashlib import sha256
import json
from pathlib import Path
from subprocess import PIPE, Popen, check_output
from tempfile import TemporaryDirectory
from threading import Timer

from context_test import package


@contextmanager
def session(binary, mode, publications=None, timeout=180):
    with Popen([binary, mode], stdin=PIPE, stdout=PIPE) as proc:
        deadline = Timer(timeout, proc.kill)
        deadline.start()

        def send(method, params, number=None):
            data = dict(jsonrpc="2.0", method=method, params=params)
            if number is not None:
                data["id"] = number
            raw = json.dumps(data).encode()
            if mode == "lsp":
                raw = f"Content-Length: {len(raw)}\r\n\r\n".encode() + raw
            else:
                raw += b"\n"
            proc.stdin.write(raw)
            proc.stdin.flush()
            if number is None:
                return
            while True:
                if mode == "mcp":
                    response = json.loads(proc.stdout.readline())
                else:
                    header = proc.stdout.readline()
                    assert header.startswith(b"Content-Length: "), header
                    length = int(header.split(b":")[1])
                    assert proc.stdout.readline() == b"\r\n"
                    response = json.loads(proc.stdout.read(length))
                if response.get("method") == "textDocument/publishDiagnostics":
                    if publications is None:
                        assert not response["params"]["diagnostics"], response
                    else:
                        publications.append(response["params"])
                    continue
                assert response["id"] == number and "result" in response, response
                return response["result"]
        try:
            yield send, proc.pid
            if mode == "lsp":
                send("shutdown", {}, -1)
                send("exit", {})
            proc.stdin.close()
            assert proc.wait(timeout=10) == 0
        finally:
            deadline.cancel()
            if proc.poll() is None:
                proc.kill()


def run(binary, root, target, count):
    entry = root / "rates"
    doc = entry / "lib.slime"
    seed = 0xA8100 if target == "native" else 0xB8100
    seen = set()
    with session(binary, "mcp") as (mcp, _), session(binary, "lsp") as (lsp, _):
        lsp("initialize", dict(rootUri=entry.as_uri(), capabilities={},
                               initializationOptions=dict(slimeCompileTarget=target)), 0)
        lsp("initialized", {})
        for version in range(1, count + 1):
            seed = (1664525 * seed + 1013904223) & 0xffffffff
            needs = " uses { Clock }" if seed & 1 else ""
            value = "Clock.now_ns()" if needs else f"{seed}u64"
            name = "rate" + str(seed % 11)
            header = f"pub fn {name}() -> u64{needs}"
            code = ('use pricing.{price}\n' + '\n' * (seed % 13) + f'/// Rate {seed}\n'
                    + header + ' { ' + value + ' }\n'
                    + 'pub fn total() -> u64' + needs + ' { ' + name + '() + price() }\n')
            doc.write_text(code)
            change = dict(uri=doc.as_uri(), version=version)
            if version == 1:
                lsp("textDocument/didOpen", dict(textDocument=dict(change, languageId="slime", text=code)))
            else:
                lsp("textDocument/didChange", dict(textDocument=change, contentChanges=[dict(text=code)]))
            cli = json.loads(check_output([binary, "context", name, "--path", entry,
                                          "--target", target, "--json"], timeout=10))
            tool = mcp("tools/call", dict(name="slime_context", arguments=dict(
                target=name, path=str(entry), compile_target=target)), version)
            assert cli == json.loads(tool["content"][0]["text"])
            api = cli["api"]
            assert api["signature"] == header and str(seed) in api["docs"]
            assert api["function"]["declared_uses"] == (["Clock"] if needs else [])
            assert api["example"] is None and api["source_sha256"] == sha256(code.encode()).hexdigest()
            assert api["graph_blake3"] not in seen
            seen.add(api["graph_blake3"])
            lines = code.splitlines()
            for index, symbol in enumerate([name, "price"]):
                pos = dict(line=len(lines)-1, character=lines[-1].index(symbol + "(") + 1)
                where = lsp("textDocument/definition", dict(textDocument=dict(uri=doc.as_uri()),
                            position=pos), 2*version+index)
                expected = root / target / "lib.slime" if index else doc
                assert where and where["uri"] == expected.as_uri(), (target, version, symbol, where)
                line = 0 if index else cli["line"] - 1
                assert where["range"]["start"]["line"] == line, (target, version, symbol, where)
                assert expected.read_text().splitlines()[line].startswith("pub fn " + symbol + "(")
    return len(seen)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("history requires Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--smoke", action="store_true")
    args = parser.parse_args()
    with TemporaryDirectory() as tmp:
        # Open documents with the same canonical root the server indexes.
        # On macOS the temporary directory can start with /var or /private/var.
        root = Path(tmp).resolve(strict=True)
        package(root / "rates", "rates", 'use pricing.{price}\npub fn total() -> u64 { price() }\n',
                ''.join(f'[target.{target}.dependencies]\npricing = {{ path = "../{target}", capabilities = [] }}\n'
                        for target in ("native", "web")))
        for index, target in enumerate(("native", "web")):
            package(root / target, "pricing", f"pub fn price() -> u64 {{ {index}u64 }}\n")
        for target in ("native", "web"):
            print(target, run(args.binary.resolve(), root, target, 6 if args.smoke else 500),
                  "distinct CLI, MCP and definition checks passed")
