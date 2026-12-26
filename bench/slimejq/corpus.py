"""Reproduce Blood cli-suite-corpus-v3's two JSON files."""
from hashlib import sha256
from pathlib import Path

# Both digests are from Blood's published v0.0.17 CLI receipt.
INPUTS = {
    "events.ndjson": "ca25d73500cfdbb3433aba9c949a497a42019a85e24788ba2d73484ad4b5a446",
    "array15m.json": "5953804a64bacc258fb5e09f4c6d46663cb25acbdb90eca970b05aaf0f0a4edc",
}


def events():
    levels = ["info", "warn", "error", "debug"]
    s1, s2 = 23, 17
    for i in range(1, 100_001):
        s1 = (s1 * 251 + 11) % 32749
        s2 = (s2 * 241 + 7) % 32719
        r = s1 * 32719 + s2
        status = 500 if r % 10 == 0 else 404 if r % 5 == 0 else 200
        ok = "true" if status == 200 else "false"
        yield (
            f'{{"id":{i},"level":"{levels[r % 4]}","status":{status},"ms":{r % 900 + 1},'
            f'"user":"u{r % 99999:05}","path":"/api/v1/items/{r % 5000}",'
            f'"shard":{r % 64},"ok":{ok},"message":"request {i} completed"}}'
        ).encode()


def prepare(root: Path) -> None:
    root.mkdir(exist_ok=True, parents=True)
    for name, digest in INPUTS.items():
        path = root / name
        if not path.exists():
            with path.open("xb") as file:
                if name == "events.ndjson":
                    file.write(b"\n".join(events()) + b"\n")
                else:
                    file.write(b"[" + b",".join(events()) + b"]\n")
        if sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError(f"{path} differs from Blood's CLI corpus")


if __name__ == "__main__":
    prepare(Path("target/slimejq/corpus"))
