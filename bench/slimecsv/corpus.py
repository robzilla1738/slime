"""Build a reproducible request log and derive expected results from its source records."""
import csv
from hashlib import sha256
from io import StringIO
import json
from pathlib import Path

ROOT = Path("target/slimecsv/corpus")
ROWS = 2_000_000
HEADER = "id,service,level,status,ms,user_id,path,message\n"


def events():
    services = ("catalog", "cart", "auth", "billing", "orders", "search", "gateway")
    levels = ("INFO", "INFO", "INFO", "INFO", "INFO", "WARN", "WARN", "DEBUG", "DEBUG", "ERROR")
    messages = ("request complete", "cache miss", "request queued", "upstream response",
                "cache hit", "request served", "retry, queued", 'route "primary"')
    state = 12345
    for i in range(1, ROWS + 1):
        state = (state * 1664525 + 1013904223) & 0xffffffff
        service = services[state % len(services)]
        level = levels[(state >> 8) % len(levels)]
        status = 503 if level == "ERROR" else 404 if level == "WARN" else 200
        ms = (state >> 12) % 1500 + 1
        yield (i, service, level, status, ms, state % 99991,
               f"/v1/{service}/{state % 5000}", messages[state >> 29])


def prepare(root):
    root.mkdir(parents=True, exist_ok=True)
    path = root / "events.csv"
    filtered = sha256(HEADER.encode())
    counts, totals = {}, {}
    digest = sha256()
    line = StringIO()
    writer = csv.writer(line, lineterminator="\n")
    with path.open("rb" if path.exists() else "xb") as file:
        if file.writable():
            file.write(HEADER.encode())
        digest.update(HEADER.encode())
        for event in events():
            level, ms = event[2], event[4]
            counts[level] = counts.get(level, 0) + 1
            totals[level] = totals.get(level, 0) + ms
            line.seek(0)
            line.truncate()
            writer.writerow(event)
            row = line.getvalue().encode()
            if file.writable():
                file.write(row)
            digest.update(row)
            if level == "ERROR":
                filtered.update(row)
    with path.open("rb") as file:
        actual = sha256()
        for chunk in iter(lambda: file.read(1 << 20), b""):
            actual.update(chunk)
    if actual.digest() != digest.digest():
        raise ValueError(f"{path} differs from the expected request log")
    return {
        "rows": ROWS, "bytes": path.stat().st_size, "sha256": digest.hexdigest(),
        "filter_sha256": filtered.hexdigest(), "counts": counts, "totals": totals,
    }


if __name__ == "__main__":
    print(json.dumps(prepare(ROOT), indent=2))
