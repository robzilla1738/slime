"""Freeze fresh inputs, then exercise cancellation repairs against a separate native register."""

import argparse
import json
import re
import secrets
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from audit_cancellation import evidence_files
from audit_edits import audit
from cancel_edits import candidate, groups
from cancel_variant import POLICY, variant
from cancellation import exercise, prove
from run import build, digest


def trial(slime, folder, spec, original, peer):
    folder.mkdir()
    first, cents = spec["first"], spec["cents"]
    policy = folder / "cancellation.contract"
    # Replace only the original tokens. Generated numbers can contain those
    # same digits and must never themselves be transformed.
    fields = {"4101": first, "4102": first + 1, "379": cents}
    policy.write_text(re.sub("4101|4102|379", lambda m: str(fields[m[0]]), POLICY.read_text()))
    live = folder / "original"
    live.mkdir()
    exercise(original, peer, True, folder=live, first=first, cents=cents)
    recording = live / "register.slimerun"
    frozen = digest(recording), digest(policy)

    binaries = {}
    for role in ("commit", "rollback", "blind"):
        source, _ = candidate(spec, role)
        binary = build(slime, folder / role, source)
        exercise(binary, peer, role == "commit", first=first, cents=cents)
        binaries[role] = binary
    prove(slime, folder, recording, binaries, policy=policy, mcp=True)
    missing = folder / "missing"
    missing.mkdir()
    prove(slime, missing, folder / "blind/register.slimerun",
          {"missing": binaries["rollback"]}, policy=policy, mcp=True)
    assert frozen == (digest(recording), digest(policy)), "input changed during proof"


def run(slime, out, count, jobs, seed):
    out.mkdir(parents=True)
    specs = groups(seed, count)
    compiler = digest(slime)
    # Even a failed trial leaves enough information to regenerate its inputs.
    print(f"Cancellation rotation seed {seed}, {count} groups, compiler {compiler}", flush=True)
    original = build(slime, out / "original", variant("commit"))
    peer = build(slime, out / "peer", variant("rollback"))

    def launch(index):
        trial(slime, out / f"{index:03}", specs[index], original, peer)
        return index

    with ThreadPoolExecutor(max_workers=jobs) as pool:
        for index in pool.map(launch, range(count)):
            print(f"Captured cancellation group {index + 1}/{count}", flush=True)
    assert compiler == digest(slime)
    files = evidence_files(out)
    files.update({str(p.relative_to(out)): digest(p) for p in out.rglob("*.contract")})
    manifest = dict(schema="slime-cancel-rotation/1", compiler=compiler, seed=seed, groups=count, files=files)
    with (out / "rotation.json").open("x") as stream:
        json.dump(manifest, stream, indent=2)
    audit(slime, out, count)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--seed", type=int)
    parser.add_argument("--groups", type=int, default=34)
    parser.add_argument("--jobs", type=int, default=1)
    args = parser.parse_args()
    if not 1 <= args.groups <= 1000 or args.jobs < 1:
        parser.error("choose 1..1000 groups and a positive job count")
    run(args.slime.resolve(), args.out.resolve(), args.groups, args.jobs,
        secrets.randbits(63) if args.seed is None else args.seed)
