"""Recreate the two generated inputs of Blood's cli-suite-corpus-v3."""
from hashlib import sha256
from pathlib import Path


# From results/v0.0.17/cli-suite.json, checked independently of the generator.
LOG_HASH = "5cd8bb327d8124c941add4ff761722957628528ea7ac02b142b62b2ff62663a4"
NAMES_HASH = "5457079e17fd4337223bab4da202b6309663d9680e91a705afcc7aac8115fbe3"


def generate_log(path: Path) -> None:
    words = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu".split()
    levels = ["ERROR", "WARN", "DEBUG"] + ["INFO"] * 17
    s1, s2 = 7, 11
    with path.open("x", encoding="ascii", newline="\n") as log:
        for i in range(500_000):
            s1 = (s1 * 251 + 11) % 32749
            s2 = (s2 * 241 + 7) % 32719
            r = s1 * 32719 + s2
            marker = " NEEDLE_A" if i % 997 == 0 else ""
            log.write(
                f"2026-12-10T12:{i // 60 % 60:02}:{i % 60:02}Z level={levels[r % 20]}"
                f" svc=svc-{r % 32:02} host=node-{r % 128:03} req={i:07}"
                f" ms={r % 900 + 1:03} trace={r:08x} msg={words[r % 12]}{marker}\n"
            )


def prepare(root: Path) -> None:
    root.mkdir(exist_ok=True)
    log = root / "log50m.txt"
    if not log.exists():
        generate_log(log)
    if sha256(log.read_bytes()).hexdigest() != LOG_HASH:
        raise ValueError(f"{log} differs from the published corpus")

    tree = root / "tree"
    extensions = ["log"] * 4 + ["txt"] * 3 + ["blood"] * 2 + ["json"]
    for i in range(10_000):
        path = tree / f"d{i // 100:02}" / f"file_{i % 100:03}.{extensions[i % 10]}"
        body = f"alpha beta gamma delta {i}\n"
        if i % 37 == 0:
            body = f"alpha beta gamma\nNEEDLE_A file {i}\n"
        if i % 100 == 0:
            path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists():
            with path.open("xb") as file:
                file.write(body.encode())
        elif path.read_bytes() != body.encode():
            raise ValueError(f"unexpected contents of {path}")

    names = sorted(str(p.relative_to(root)) for p in tree.rglob("*") if p.is_file())
    if sha256("".join(f"{name}\n" for name in names).encode()).hexdigest() != NAMES_HASH:
        raise ValueError(f"{tree} differs from the published filename manifest")
