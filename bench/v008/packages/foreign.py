"""Link two real packages together, then keep both hosts through edits and reverts."""

import json
import os
from pathlib import Path
import subprocess
import tomllib

HERE = Path(__file__).resolve().parent

# The first two edits change behavior without changing either foreign signature.
# The renames change both the public C export and the safe Rust API.
POLICY = "order_policy"
SCORE = "dispatch_score"
CHANGES = {
    POLICY: [(".ReviewConflict => 4u32", ".ReviewConflict => 9u32"),
             ("order_policy_decide_code", "order_policy_classify"),
             ("decide_code_ffi", "classify_ffi")],
    SCORE: [("b.id < a.id", "b.id > a.id"), ("best", "choose_nearest")],
}
STEPS = [
    ("baseline", 0, 0),
    ("policy_body", 1, 0),
    ("score_body", 1, 1),
    ("policy_break", 2, 1),
    ("score_break", 2, 2),
    ("policy_revert", 0, 2),
    ("score_revert", 0, 0),
]


def command(cwd, *argv, refused=None):
    env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(cwd / "cargo"))
    result = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, text=True, timeout=180)
    if refused:
        symbol, categories = refused
        assert result.returncode > 0 and symbol in result.stderr, (argv, result.stderr)
        assert any(term in result.stderr.lower() for term in categories), result.stderr
    elif result.returncode or "duplicate symbol" in result.stderr or "multiple definition" in result.stderr:
        raise RuntimeError(f"{argv}: {result.returncode}\n{result.stdout}\n{result.stderr}")
    return result.stdout.strip()


def revision(source, name, phase):
    edits = CHANGES[name] if phase == 2 else CHANGES[name][:phase]
    for original, replacement in edits:
        assert original in source, f"missing {name} edit: {original}"
        source = source.replace(original, replacement)
    return source


def verify_links(binary, root, *, cli, digest, stage_release, cases, version):
    """Keep the compiler cache, generated packages, Cargo graph and C++ object live."""
    root.mkdir()
    sources = {}
    for case in cases:
        name = case.dependency
        stage_release(case, root / name, version)
        sources[name] = (root / name / "src/lib.slime").read_text()
    (root / "Cargo.toml").write_text("""[workspace]
[package]
name = "cart_probe"
version = "0.1.0"
edition = "2021"

[[bin]]
name = "cart_probe"
path = "main.rs"

[dependencies]
order_policy = { path = "rust/order_policy" }
dispatch_score = { path = "rust/dispatch_score" }
""")
    cxx = os.environ.get("CXX", "c++")
    compile_cpp = [cxx, "-std=c++17", "-O2", "-Wall", "-Wextra", "-Werror",
                   "-Ic/order_policy", "-Ic/dispatch_score", "-c", "client.cpp"]
    archives = [f"c/{n}/lib{n}.a" for n in (POLICY, SCORE)]
    cargo = ["cargo", "build", "--frozen"]
    rust_host = root / "cargo/debug/cart_probe"
    previous = {}
    previous_output = None
    receipts = {}
    stages = []
    for label, policy, score in STEPS:
        phases = {POLICY: policy, SCORE: score}
        expected = f"{9 if policy else 4} 2 3 {11 if score else 7} 1"
        prior_object = digest(root / "client.o") if previous else None
        for name, phase in phases.items():
            if previous.get(name) == phase:
                continue
            package = root / name
            (package / "src/lib.slime").write_text(revision(sources[name], name, phase))
            for target in ("c", "rust"):
                dest = root / target / name
                flags = ["--locked"] if target == "rust" else []
                result = json.loads(cli(binary, package, "build", ".", "--lib", "--target", target,
                                        "--release", "--offline", "--reuse", "--json", "--out", dest, *flags))
                assert result["ok"] and result["c_header_sha256"] == digest(dest / f"{name}.h")
            lock = tomllib.loads((package / "slime.lock").read_text())["package"]
            assert len(lock) == 1 and (lock[0]["name"], lock[0]["version"]) == (name, version)
            receipt = {
                "package": lock[0]["sha256"],
                "header": digest(root / "c" / name / f"{name}.h"),
                "rust": digest(root / "rust" / name / "src/lib.rs"),
                "object": digest(root / "c" / name / f"lib{name}.o"),
            }
            assert receipt == receipts.setdefault((name, phase), receipt), (name, phase, receipt)
            if phase:
                base = receipts[name, 0]
                assert receipt["package"] != base["package"] and receipt["object"] != base["object"]
                for surface in ("header", "rust"):
                    assert (receipt[surface] != base[surface]) == (phase == 2)

        # Verify the last known-good executables independently of the new archives.
        if previous:
            assert command(root, "./client") == command(root, rust_host) == previous_output
        breaking = [n for n in phases if phases[n] == 2 and previous.get(n) != 2]
        for name in breaking:
            old_c = CHANGES[name][1][0]
            old_rust = CHANGES[name][-1][0]
            command(root, *compile_cpp, "-o", "stale.o",
                    refused=(old_c, ("undeclared", "not declared")))
            command(root, cxx, "client.o", *archives, "-o", "stale",
                    refused=(old_c, ("undefined symbol", "undefined reference")))
            command(root, *cargo, refused=(old_rust, ("error[e0425]",)))
            assert digest(root / "client.o") == prior_object

        # A behavior-only change must reach a retained C++ object and an
        # unchanged safe Rust consumer. Only rewrite clients for API changes.
        migrate = not previous or any((phases[n] == 2) != (previous[n] == 2) for n in phases)
        if migrate:
            for source_name, dest in [("client.cpp", "client.cpp"), ("client.rs", "main.rs")]:
                host = (HERE / source_name).read_text()
                for name, phase in phases.items():
                    if phase == 2:
                        for old, new in CHANGES[name][1:]:
                            host = host.replace(old, new)
                (root / dest).write_text(host)
            command(root, *compile_cpp, "-o", "client.o")
        else:
            assert digest(root / "client.o") == prior_object
        command(root, cxx, "client.o", *archives, "-o", "client")
        if not previous:
            command(root, "cargo", "generate-lockfile", "--offline")
            cargo_lock = digest(root / "Cargo.lock")
        command(root, *cargo)
        assert digest(root / "Cargo.lock") == cargo_lock
        for host in ("./client", rust_host):
            actual = command(root, host)
            assert actual == expected, (label, host, actual, expected)
        stages.append({"step": label, "output": expected, "retainedCppObject": not migrate,
                       "clientObject": digest(root / "client.o"),
                       "refusedStaleApi": breaking, "cpp": digest(root / "client"), "rust": digest(rust_host)})
        previous, previous_output = phases, expected
    return {"foreignClients": stages, "cargoLock": cargo_lock,
            "revisions": {f"{name}:{phase}": receipt for (name, phase), receipt in receipts.items()}}
