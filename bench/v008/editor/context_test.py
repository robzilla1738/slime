"""Exercise target-specific CLI and MCP lookups on the same compiler."""
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def lookup(binary, root, symbol, target, tokens=2000):
    request = dict(jsonrpc="2.0", id=1, method="tools/call", params=dict(name="slime_context",
                   arguments=dict(target=symbol, path=str(root), compile_target=target, tokens=tokens)))
    cli = subprocess.check_output([binary, "context", symbol, "--path", root, "--tokens", str(tokens),
                                   "--target", target, "--json"], timeout=10)
    response = subprocess.check_output([binary, "mcp"], input=(json.dumps(request) + "\n").encode(), timeout=10)
    report = json.loads(cli)
    assert json.loads(json.loads(response)["result"]["content"][0]["text"]) == report
    assert report["schema_version"] == 2 and report["estimated_tokens"] <= tokens
    assert report["snippet"] == ""
    api = report["api"]
    if api is not None:
        source = Path(report["file"]).read_bytes()
        assert api["source_sha256"] == sha256(source).hexdigest() and api["compile_target"] == target
        assert len(api["graph_blake3"]) == 64
        if not report["truncated"]:
            assert source[api["byte_start"]:api["byte_end"]].decode().rstrip() == report["definition"]
    return report


def package(root, name, code, deps=""):
    root.mkdir()
    (root / "slime.toml").write_text(f'[package]\nname = "{name}"\nversion = "0.1.0"\n'
                                     'edition = "2026"\n[lib]\npath = "lib.slime"\n' + deps)
    (root / "lib.slime").write_text(code)


def check(binary):
    dispatch = Path(__file__).resolve().parents[3] / "packages/dispatch_score"
    api = lookup(binary, dispatch, "dispatch_score.score", "native")["api"]
    assert api["signature"] == "pub fn score(p: Point, @uniform query: Query) -> Rank", api
    assert api["attributes"] == ["@cpu_gpu"] and api["function"]["cpu_gpu"]
    assert [p["mode"] for p in api["function"]["parameters"]] == ["read", "read"]
    assert api["docs"] is None and api["package"] == "dispatch_score"
    assert api["example"]["name"] == "full point excluded and ties prefer lower IDs"
    assert "best(best(a, b), c).id == 7u32" in api["example"]["source"]
    subprocess.run([binary, "test", dispatch, "--no-record", "--all", "--fresh"], check=True, timeout=30)
    small = lookup(binary, dispatch, "score", "web", 3)
    assert small["truncated"] and small["api"] is None
    legacy = json.loads(subprocess.check_output([binary, "context", "score", "--path", dispatch, "--json"]))
    assert legacy["schema_version"] == 1 and "api" not in legacy

    with TemporaryDirectory() as name:
        d = Path(name)
        app = d / "rates"
        package(app, "rates", 'use pricing.{price}\npub fn outer() -> u32 { price() }\n'
                'pub fn shared() -> u32 { 0u32 }\n',
                ''.join(f'[target.{t}.dependencies]\npricing = {{ path = "../{t}", capabilities = [] }}\n'
                        for t in ("native", "web")))
        for i, target in enumerate(("native", "web")):
            code = f'/// Price on {target}\npub fn price() -> u32 {{ {i}u32 }}\n'
            package(d / target, "pricing", code + "pub fn shared() -> u32 { price() }\n")
        for target in ("native", "web"):
            provider = lookup(binary, app, "pricing.price", target)
            assert target == Path(provider["file"]).parent.name
            assert target in provider["api"]["docs"]
            assert provider["api"]["example"] is None
            assert lookup(binary, app, "rates.shared", target)["api"]["package"] == "rates"
            failed = subprocess.run([binary, "context", "shared", "--path", app, "--target", target],
                                    capture_output=True, text=True, timeout=10)
            assert failed.returncode and all(s in failed.stderr for s in ("ambiguous", "rates.shared", "pricing.shared"))
        outer = lookup(binary, app, "outer", "native")
        assert not outer["diagnostics"], outer
        native = outer["api"]
        web = lookup(binary, app, "outer", "web")["api"]
        assert native["graph_blake3"] != web["graph_blake3"]
        with (d / "web/lib.slime").open("a") as src:
            src.write("fn other() -> u32 { 7u32 }\n")
        assert web["graph_blake3"] != lookup(binary, app, "outer", "web")["api"]["graph_blake3"]
        assert native == lookup(binary, app, "outer", "native")["api"]
        code = (app / "lib.slime").read_text()
        (app / "lib.slime").write_text(code.replace("{ price() }", "{ typo() }"))
        errors = lookup(binary, app, "outer", "native")["diagnostics"]
        assert any("E0211" in diag and "typo" in diag for diag in errors), errors
        (app / "lib.slime").write_text(code)
        asset = app / "weights.bin"
        asset.write_bytes(bytes([1]))
        (app / "lib.slime").write_text(code.replace("{ price() }",
            '{ let data = embed("weights.bin")\n price() + data[0usize].to_u32() }'))
        first = lookup(binary, app, "outer", "web")
        assert not first["diagnostics"], first
        asset.write_bytes(bytes([2]))
        second = lookup(binary, app, "outer", "web")
        assert first["api"]["source_sha256"] == second["api"]["source_sha256"]
        assert first["api"]["graph_blake3"] != second["api"]["graph_blake3"]
        src = d / "clock.slime"
        src.write_text("fn now() -> u64 { Clock.now_ns() }\n"
                       "pub fn sample() -> u64 uses { Clock } { now() }\n")
        assert lookup(binary, src, "now", "native")["api"]["function"]["inferred_uses"] == ["Clock"]
        info = lookup(binary, src, "sample", "native")["api"]
        assert info["signature"] == "pub fn sample() -> u64 uses { Clock }"
        assert info["function"]["declared_uses"] == ["Clock"]
        src.write_text("fn now() -> u64 { Clock.now_ns() }\n"
                       "fn nested() -> u64 { now() }\n"
                       "pub fn sample() -> u64 { nested() }\n")
        result = subprocess.run([binary, "check", src, "--json"], capture_output=True, timeout=10)
        assert result.returncode == 1
        diagnostic, = json.loads(result.stdout)
        assert diagnostic["code"] == "E0315"
        assert "sample -> nested -> now" in diagnostic["helps"][-1]
        fix, = diagnostic["suggestions"]
        a, b = fix["byte_range"]
        code = src.read_bytes()
        src.write_bytes(code[:a] + fix["replacement"].encode() + code[b:])
        subprocess.run([binary, "check", src], check=True, timeout=10)

        frame = ('fn delta() -> f32 { Clock.delta_secs() }\n'
                 'test "frame" {\n'
                 '    with { Clock.Fixed(dt: 0.25f32) } { assert delta() == 0.25f32 }\n'
                 '}\n')
        src.write_text(frame)
        test = [binary, "test", src, "--fresh", "--all", "--no-record"]
        subprocess.run(test, check=True, timeout=10)
        src.write_text(frame.replace("assert delta() == 0.25f32", "let wall = Clock.now_ns()"))
        result = subprocess.run(test, capture_output=True, text=True, timeout=10)
        assert result.returncode and "E0323" in result.stderr and "Clock.now_ns" in result.stderr
    print("Verified Dispatch source test, signatures, effects, target graph, ambiguity, budget and MCP parity")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("context checks require Python assertions")
    check(Path(sys.argv[1]).resolve())
