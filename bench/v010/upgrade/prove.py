"""Run P03 on temporary copies of the repository's packages and applications."""
import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]
LIB = Path("src/lib.slime")


def require(condition, detail):
    if not condition:
        raise AssertionError(detail)


def run(slime, *args, code=0):
    result = subprocess.run([slime, *args], text=True, capture_output=True)
    require(result.returncode == code, (args, result.returncode, result.stderr, result.stdout))
    return result.stdout


def upgrade(slime, *paths, broken=False):
    data = json.loads(run(slime, "upgrade-diff", *paths, "--json", code=3 if broken else 0))
    require(data["breaking"] == broken, data)
    return data


def copy(root, source, name):
    dest = root / name
    shutil.copytree(ROOT / source, dest, ignore=shutil.ignore_patterns("target", ".slime"))
    return dest


def restore(slime, app, data):
    change = data["proposal"]
    require(change["applied"] and change["restore"], data)
    report = json.loads(run(slime, "upgrade-diff", app, "--restore", change["restore"], "--json"))
    require(report["restored"] == change["restore"], report)


def importer(slime, root):
    app = copy(root, "apps/slime_importer", "apps/slime_importer")
    base = copy(root, "packages/order_policy", "packages/order_policy")
    new = copy(root, "packages/order_policy", "packages/order_policy_next")
    manifest = new / "slime.toml"
    manifest.write_text(manifest.read_text().replace("0.1.0", "0.1.1"))
    with (new / LIB).open("a") as source:
        source.write("\n@no_alloc\npub fn rejects_negative(cents:i64)->bool { cents < 0i64 }\n")
    tracked = [app / "slime.toml", app / "slime.lock", app / "src/main.slime"]

    def snapshot():
        return [p.read_bytes() for p in tracked]

    def tests():
        lines = run(slime, "test", "--no-record", app).splitlines()
        require(any("4 passed; 0 failed" in line for line in lines), lines)
        return [line.split(" ...")[0] for line in lines if " ... ok" in line]

    before = snapshot()
    expected = tests()
    require(len(expected) == 4, expected)
    args = (base, new, "--consumer", app)
    preview = upgrade(slime, *args, "--plan")
    require(not preview["proposal"]["applied"] and snapshot() == before, preview)
    updated = upgrade(slime, *args, "--apply")
    require(preview["proposal"]["edits"] == updated["proposal"]["edits"], updated)
    require(updated["replay"]["tests"] == 8, updated)
    require(all(a != b for a, b in zip(snapshot()[:2], before[:2])), updated)
    require(b"order_policy_next" in tracked[0].read_bytes() and tests() == expected, updated)
    restore(slime, app, updated)
    require(snapshot() == before and tests() == expected, "restore changed app")
    print("Importer: 4/4 before, upgraded and restored; 8 replay checks per plan; exact bytes")


def day():
    for i in range(2880):
        now = i * 30_000
        if i % 2:
            # An insert, an idempotent retry, a negative amount and a conflict.
            cents, prior, existing, result = [
                (700, False, 0, 1), (700, True, 700, 2),
                (-1, False, 0, 3), (700, True, 710, 4),
            ][i // 2 % 4]
            function = "decide_code_ffi"
            args = [f"u64:{i}", f"i64:{cents}", f"bool:{str(prior).lower()}", f"i64:{existing}"]
        else:
            deadline = now + (i // 2 % 5 - 2) * 100 if now else 0
            function = "within_deadline_ffi"
            args = [f"u64:{now}", f"u64:{deadline}"]
            result = int(now < deadline)
        yield dict(id=f"ms-{now}", package="order_service", function=function,
                   args=args, expect=f"u32:{result}")


def history(slime, root):
    base = copy(root, "apps/order_service", "service")
    new = copy(root, "apps/order_service", "new")
    history_path = root / "day.jsonl"
    history_path.write_text("".join(json.dumps(entry) + "\n" for entry in day()))
    source = (base / LIB).read_text()
    cases = []
    # Five boundary errors and five safe rewrites for each of the four decisions.
    for variant, result in [("Insert(_)", 1), ("Unchanged", 2), ("RejectNegative", 3), ("ReviewConflict", 4)]:
        original = f".{variant} => {result}u32,"
        require(source.count(original) == 1, original)
        for step in range(1, 6):
            for broken in [False, True]:
                value = f"{result + step}u32" if broken else f"({result + step}u32 - {step}u32)"
                cases.append((source.replace(original, f".{variant} => {value},"), broken))
    require(len(set(cases)) == 40, "distinct changes")
    elapsed = []
    start = time.monotonic()
    for text, broken in cases:
        (new / LIB).write_text(text)
        tick = time.monotonic()
        data = upgrade(slime, base, new, "--history", history_path, broken=broken)
        elapsed.append(time.monotonic() - tick)
        replay = data["replay"]
        require(replay["recordings"] == 2880, data)
        groups = replay["groups"]
        if broken:
            require({g["target"] for g in groups} == {"native", "web"}, groups)
            require(len(groups) == 2 and all(
                g["cause"] == "result" and not g["wanted"] and g["count"] == 360
                for g in groups), groups)
        else:
            require(not groups, groups)
    print(f"Order Service: 20 harmful, 20 harmless; 2,880 records/day; "
          f"max day {max(elapsed):.3f}s; all 40 {time.monotonic() - start:.3f}s")
    require(max(elapsed) < 60, elapsed)


# Each real call is kept public throughout the staged additions. The other
# seventy APIs are published in source order with their actual implementations.
CALLS = {
    "varint_wire": ("zigzag_encode(-7i64)", "13u64", "v == -7i64", "14u64"),
    "color_oklab": ("srgb_to_linear(0.0f32)", "0.0f32", "c == 0.0f32", "1.0f32"),
    "queue": ("retry_backoff_ms(3u32, 2u64, 20u64)", "16u64", "attempt == 3u32", "17u64"),
    "retry_backoff": ("backoff_delay_ms(1u64, 2u64, 3u32, 4u64)", "2u64", "cap_ms == 2u64", "1u64"),
    "order_policy": ("decide_code_ffi(1u64, 7i64, false, 0i64)", "1u32", "id == 1u64", "2u32"),
    "crc_hash": ("mix_hash64(11400714819323198485u64, 0u64)", "0u64", "b == 0u64", "11u64"),
    "ops": ('is_sensitive_key("password")', "true", "key.len() == 8usize", "false"),
    "db": ("is_retryable_db_code(17u32)", "true", "code == 17u32", "false"),
    "audio_graph": ("clamp_f32(4.0f32, 0.0f32, 2.0f32)", "2.0f32", "x == 4.0f32", "4.0f32"),
    "lens_core": ("bin_window_start(50u64, 20u64, 0u32)", "50u64", "bin_index == 0u32", "70u64"),
}


def private(source, names):
    for name in names:
        pattern = rf'^(?:@export\("[^"]+"\)\n)?pub fn {name}\('
        source, count = re.subn(pattern, f"fn {name}(", source, flags=re.MULTILINE)
        require(count == 1, name)
    return source


def campaign(slime, root):
    safe = broken = 0
    for name, (call, expected, condition, other) in CALLS.items():
        case = root / name
        if name == "audio_graph":
            copy(case, "packages/audio_biquad", "audio_biquad")
        base = copy(case, "packages/" + name, "installed")
        new = copy(case, "packages/" + name, "candidate")
        source = (base / LIB).read_text()
        manifest = (base / "slime.toml").read_text()
        anchor = call.split("(")[0]
        api = [f for f in re.findall(r"^pub fn (\w+)\(", source, re.MULTILINE) if f != anchor]
        client = case / "client"
        client.mkdir()
        dependency = client / "slime.toml"
        original = ('[package]\nname = "client"\ntargets = ["native"]\n[dependencies]\n'
                    f'{name} = {{ path = "../installed", capabilities = [] }}\n')
        dependency.write_text(original)
        (client / "lib.slime").write_text(
            f'use {name}.{anchor}\ntest "consumer" {{ assert {call} == {expected} }}\n')
        args = (base, new, "--consumer", client, "--apply")

        def release(directory, number, text):
            version = f'version = "0.1.{number}"'
            (directory / "slime.toml").write_text(manifest.replace('version = "0.1.0"', version))
            (directory / LIB).write_text(text)

        for i, function in enumerate(api):
            release(base, i, private(source, api[i:]))
            release(new, i + 1, private(source, api[i + 1:]))
            report = upgrade(slime, *args)
            require(report["from"] != report["to"] and report["replay"]["tests"] == 1, report)
            require(any(c["item"] == function and c["aspect"] == "signature"
                        for c in report["changes"]), report)
            require("../candidate" in dependency.read_text(), report)
            restore(slime, client, report)
            require(dependency.read_text() == original, dependency)
            safe += 1

        release(base, len(api), source)
        body = source.index("{", source.index(f"pub fn {anchor}(")) + 1
        changed = source[:body] + f"\n    if {condition} {{ return {other} }}\n" + source[body:]
        grant = "\npub fn event_time()->u64 uses { Clock } { Clock.now_ns() }\n"
        for i, (cause, variant) in enumerate([
            ("replay", changed), ("signature", private(source, [anchor])),
            ("capabilities", source + grant),
        ], 1):
            release(new, len(api) + i, variant)
            report = upgrade(slime, *args, broken=True)
            require(any(c["breaking"] and c["aspect"] == cause for c in report["changes"]), report)
            require(dependency.read_text() == original, dependency)
            require(not (report.get("proposal") or {}).get("applied"), report)
            broken += 1
        print(f"{name}: {len(api)} additions, 3 breaks")
    require((safe, broken) == (70, 30), (safe, broken))
    print(f"Applications: {safe} applied and restored, {broken} blocked")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    suites = {"importer": importer, "history": history, "campaign": campaign}
    parser.add_argument("suite", choices=list(suites) + ["all"], default="all", nargs="?")
    args = parser.parse_args()
    for name, check in suites.items():
        if args.suite in ("all", name):
            with tempfile.TemporaryDirectory(prefix="p03-") as directory:
                check(args.slime.resolve(), Path(directory))


if __name__ == "__main__":
    main()
