"""Replay every durable Rust library publication prefix and check ownership boundaries."""
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess as sp
import sys
import tempfile


compiler = Path(sys.argv[1]).resolve()
pending = Path(".slime-native/pending")
receipt = "engine.slime-native.json"
archive, obj = "libengine.a", "libengine.o"
wrapper = ["Cargo.toml", "build.rs", "src/lib.rs"]
auxiliary = ["engine.h", *wrapper]
old_source = "pub fn scalar(x: i32) -> i32 { x + 7 }"
new_source = "pub fn scalar(x: i64) -> i64 { x + 19 }"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def snapshot(folder):
    return {p.relative_to(folder).as_posix(): p.read_bytes() for p in folder.rglob("*")
            if ".slime-native" not in p.relative_to(folder).parts and p.is_file()}


def verify(files):
    manifest = json.loads(files[receipt])
    assert manifest["schema_version"] == 1
    names = [entry["name"] for entry in manifest["artifacts"]]
    assert sorted(names) == sorted([*auxiliary, obj, archive]), names
    for entry in manifest["artifacts"]:
        data = files[entry["name"]]
        assert data and entry["bytes"] == len(data) and entry["sha256"] == sha(data)


def write_files(folder, files):
    folder.mkdir(parents=True, exist_ok=True)
    for name, data in files.items():
        path = folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)


def prefixes(original, staged):
    # Model each rename from the original bytes, including the separate
    # removal of the empty nested directory before link inputs become public.
    public, journal = original.copy(), staged.copy()
    nested = pending / "src"
    yield public, journal, [nested]
    for name in (receipt, archive, obj):
        if name in public:
            del public[name]
            yield public, journal, [nested]
    for name in auxiliary:
        if name == "src/lib.rs" and not original:
            yield public, journal, [nested, "src"]
        public[name] = journal.pop(name)
        yield public, journal, [nested]
    yield public, journal, []
    for name in (obj, archive, receipt):
        public[name] = journal.pop(name)
        yield public, journal, []


def exercise(root):
    src = root / "engine.slime"
    live = root / "live"
    env = dict(os.environ, SLIME_CACHE_DIR=str(root / "cache"))
    for key in ("CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH", "OBJC_INCLUDE_PATH"):
        env.pop(key, None)

    def build(dest, target="rust", fail=False):
        result = sp.run([compiler, "build", src, "--target", target, "--lib", "--reuse",
                         "--offline", "--json", "-o", dest], cwd=root, env=env,
                        capture_output=True, timeout=60)
        assert result.returncode == int(fail), result
        if fail:
            return result.stderr
        report = json.loads(result.stdout)
        assert report["ok"] and all(Path(p).is_file() for p in report["artifacts"])
        return report["native_reuse"]

    src.write_text(old_source)
    assert build(live) == "miss"
    verify(snapshot(live))
    (live / "src/notes.txt").write_text("application data")
    original = snapshot(live)
    src.write_text(new_source)
    mode = stat.S_IMODE(live.stat().st_mode)
    live.chmod(0o555)
    try:
        assert b"cannot publish native library" in build(live, fail=True)
    finally:
        live.chmod(mode)
    assert snapshot(live) == original
    guard = receipt + ".before-v1"
    commit = "receipt-v1"
    committed = snapshot(live / pending)
    staged = committed.copy()
    seal, body = staged.pop(guard).split(b"\n", 1)
    assert seal.decode() == sha(body)
    staged[receipt] = staged.pop(commit)
    assert body.splitlines()[0].decode() == sha(staged[receipt])
    verify(staged)
    for name in ("engine.h", "src/lib.rs", archive, obj):
        assert staged[name] != original[name], name
    expected = original | staged

    # Recovery must precede codegen. A failing compiler cannot produce any
    # of the bytes that should be restored from the journal.
    probe = root / "probe.slime"
    probe.write_text("pub fn probe() -> i32 { 99 }")
    clang = root / "clang"
    clang.write_text("#!/bin/sh\necho expected-clang-failure >&2\nexit 71\n")
    clang.chmod(0o755)
    failing_env = dict(env, PATH=str(root) + os.pathsep + env["PATH"])

    def recover(dest, recovered=None):
        before = snapshot(dest)
        staged_before = snapshot(dest / pending)
        result = sp.run([compiler, "build", probe, "--target", "c", "--lib", "--offline",
                         "-o", dest], cwd=root, env=failing_env, capture_output=True, timeout=60)
        assert result.returncode == 1, result
        if recovered is not None:
            assert b"expected-clang-failure" in result.stderr, result
            assert not (dest / pending).exists() and snapshot(dest) == recovered, dest
        else:
            assert b"cannot stage build output" in result.stderr, result
            assert (dest / pending).is_dir() and snapshot(dest) == before, dest
            assert snapshot(dest / pending) == staged_before, dest
        return result.stderr

    counts = {}
    for phase, prior in [("initial", {}), ("replacement", original)]:
        for index, (public, journal, folders) in enumerate(prefixes(prior, staged)):
            dest = root / phase / str(index)
            write_files(dest, public)
            write_files(dest / pending, journal)
            for folder in folders:
                (dest / folder).mkdir(exist_ok=True)
            recover(dest, prior | staged)
        counts[phase] = index + 1

    # A real interrupted build records prior public bytes. Check each
    # publication boundary as well as the legacy journals exercised above.
    for index, (public, journal, folders) in enumerate(prefixes(original, staged)):
        dest = root / "guarded" / str(index)
        guarded = journal | {guard: committed[guard]}
        if receipt in guarded:
            guarded[commit] = guarded.pop(receipt)
        write_files(dest, public)
        write_files(dest / pending, guarded)
        for folder in folders:
            (dest / folder).mkdir(exist_ok=True)
        recover(dest, expected)
    counts["guarded"] = index + 1

    # Change a destination under an interrupted publication without changing
    # its mtime or length. No member may be installed until recovery is safe.
    conflicts = [receipt, archive, obj, *auxiliary]
    for name in conflicts:
        dest = root / "conflicts" / name.replace("/", "-")
        write_files(dest, original)
        write_files(dest / pending, committed)
        path = dest / name
        times = path.stat()
        path.write_bytes(original[name][:-1] + bytes([original[name][-1] ^ 1]))
        os.utime(path, ns=(times.st_atime_ns, times.st_mtime_ns))
        assert b"native output changed" in recover(dest)
        path.write_bytes(original[name])
        recover(dest, expected)

    # Missing metadata cannot downgrade a new journal to legacy recovery.
    damaged = {
        "missing-guard": {k: v for k, v in committed.items() if k != guard},
        "torn-guard": committed | {guard: committed[guard][:-1]},
        "changed-receipt": committed | {commit: committed[commit] + b" "},
        "missing-receipt": {k: v for k, v in committed.items() if k != commit},
    }
    for case, journal in damaged.items():
        dest = root / case
        write_files(dest, original)
        write_files(dest / pending, journal)
        recover(dest)

    external = root / "external"
    write_files(external, {"lib.rs": staged["src/lib.rs"]})
    invalid = ("damaged", "extra", "redirected")
    for case in invalid:
        dest = root / case
        write_files(dest, original)
        journal = dest / pending
        if case == "redirected":
            write_files(journal, {name: data for name, data in staged.items() if name != "src/lib.rs"})
            (journal / "src").symlink_to(external, target_is_directory=True)
        else:
            name = "src/lib.rs" if case == "damaged" else "src/extra.rs"
            write_files(journal, staged | {name: b"unexpected"})
        recover(dest)
    assert snapshot(external) == {"lib.rs": staged["src/lib.rs"]}

    for name in [*wrapper, "src"]:
        dest = root / "owned" / name.replace("/", "-")
        write_files(dest, {name: b"application data"})
        build(dest, fail=True)
        assert snapshot(dest) == {name: b"application data"} and not (dest / pending).exists()
    redirected = root / "redirected-output"
    redirected.mkdir()
    user_src = root / "customer-src"
    write_files(user_src, {"lib.rs": original["src/lib.rs"]})
    (redirected / "src").symlink_to(user_src, target_is_directory=True)
    build(redirected, fail=True)
    assert (redirected / "src").is_symlink() and not snapshot(redirected)
    assert snapshot(user_src) == {"lib.rs": original["src/lib.rs"]}

    # Older cartridges only identified the generator in src/lib.rs. Upgrade
    # the complete trio, but preserve a project with any unrelated member.
    legacy = {name: original[name].split(b"\n", 1)[1] for name in wrapper}
    assert legacy["Cargo.toml"].startswith(b"[package]")
    assert legacy["build.rs"].startswith(b"fn main()")
    assert legacy["src/lib.rs"].startswith(b"//! Generated by slime-interop")
    for name in wrapper:
        dest = root / "modified-legacy" / name.replace("/", "-")
        files = legacy | {name: b"application data"}
        write_files(dest, files)
        assert b"unrelated Rust wrapper" in build(dest, fail=True)
        assert snapshot(dest) == files and not (dest / pending).exists()
    upgrade = root / "legacy"
    write_files(upgrade, legacy)
    assert b"Rust wrapper" in build(upgrade, "c", fail=True)
    assert snapshot(upgrade) == legacy
    assert build(upgrade) == "miss"
    updated = snapshot(upgrade)
    verify(updated)
    assert all(updated[name] == staged[name] for name in wrapper)
    assert build(upgrade) == "hit" and snapshot(upgrade) == updated

    assert build(live) == "hit"
    assert not (live / pending).exists() and snapshot(live) == expected
    src.write_text(old_source)
    targets = ("c", "native")
    for target in targets:
        assert b"Rust wrapper" in build(live, target, fail=True)
        assert snapshot(live) == expected and not (live / pending).exists()
    # A partial wrapper can still be used with a restored build script.
    for name in wrapper:
        dest = root / "partial" / name.replace("/", "-")
        write_files(dest, {name: staged[name]})
        assert b"Rust wrapper" in build(dest, "c", fail=True)
        assert snapshot(dest) == {name: staged[name]} and not (dest / pending).exists()
    src.write_text(new_source)
    assert build(live) == "hit" and snapshot(live) == expected
    return {"ok": True, "journal_prefixes": sum(counts.values()), "prefixes": counts, "invalid_journals": [*invalid, *damaged],
            "guarded_conflicts": conflicts,
            "protected_destinations": [*wrapper, "src", "src symlink"], "refused_targets": targets,
            "legacy_upgrade": True, "protected_legacy_members": wrapper,
            "receipt_sha256": sha(staged[receipt]), "compiler_sha256": sha(compiler.read_bytes()),
            "driver_sha256": sha(Path(__file__).read_bytes())}


with tempfile.TemporaryDirectory(prefix="slime-rust-publication-") as scratch:
    print(json.dumps(exercise(Path(scratch))))
