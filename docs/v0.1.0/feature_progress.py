"""Build a read-only progress page. The qualification ledger remains authoritative."""
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent
LEDGER = "origin/v0.1.0/ledger"


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def render():
    rev = git("rev-parse", LEDGER)
    ledger = json.loads(git("show", rev + ":ledger.json"))
    jobs = json.loads((ROOT / "plan.json").read_text())["orders"]
    tracking = json.loads((ROOT / "feature-evidence.json").read_text())
    ids = {job["id"] for job in jobs}
    if not tracking.keys() <= ids:
        raise ValueError("Unknown feature evidence ID")
    done = set(ledger["accepted"])
    provisional = set(ledger["provisional"])
    active = ledger["active"]
    review = ledger["review"]
    held = ledger["held"]
    queue = ids - done - provisional - active.keys() - review.keys() - held.keys()
    shipped = set(done)
    for key, row in tracking.items():
        if row["state"] == "Implemented":
            if not row.get("proof") or not row.get("commit"):
                raise ValueError(f"{key} needs a revision and focused proof")
            shipped.add(key)

    lines = [
        "# Slime 0.1.0 feature progress",
        "",
        "[Qualification backlog](QUALIFICATION-BACKLOG.md) · [Roadmap](ROADMAP.md) · "
        "[Development branch](https://github.com/robzilla1738/slime/tree/v0.1.0/development)",
        "",
        f"**{len(shipped)} of {len(ids)} orders have confirmed implementations.** "
        "This is a lower bound. Existing provisional work stays visible while its functionality is checked against the brief. "
        "An implementation can have focused proof and still need release qualification.",
        "",
        f"Ledger [`{rev[:12]}`](https://github.com/robzilla1738/slime/commit/{rev}) "
        f"records {len(done)} accepted, {len(provisional)} provisional, {len(active)} building, "
        f"{len(review)} in review, {len(held)} held and {len(queue)} unclaimed.",
        "",
        "Use focused checks for each change. Fix correctness, safety and data loss before dependents use that path. "
        "Reserve full cross-platform CI and exhaustive performance comparisons for major integrations and final qualification. "
        "The existing acceptance criteria apply throughout.",
        "",
        "| Order | Deliverable | Implementation | Qualification |",
        "| --- | --- | --- | --- |",
    ]
    rows = []
    for job in jobs:
        key = job["id"]
        if key in active:
            order = 0
            state = "Building"
            status = "Open"
        elif key in review:
            order, state, status = 1, "In review", "Open"
        elif key in provisional:
            order, state = 2, "Scope check pending"
            status = "[Provisional](QUALIFICATION-BACKLOG.md#open-orders)"
        elif key in held:
            order, state, status = 3, "Review required", "Held"
        elif key in queue:
            deps = sorted(set(job["needs"]) - done - provisional)
            order, state, status = 4, "Ready" if not deps else "Needs " + ", ".join(deps), "Open"
        else:
            order, state, status = 5, "Implemented", "Accepted"
        if key in tracking and key not in done:
            row = tracking[key]
            state = row["state"]
            if row.get("proof"):
                state = f'[{state}]({row["proof"]})'
            state += " · " + row["note"]
        title = job["title"].replace("|", "&#124;")
        rows.append((order, key, f"| [{key}](work/{key}.md) | {title} | {state} | {status} |"))
    lines.extend(row for _, _, row in sorted(rows))
    lines.extend([
        "",
        "Refresh from a current ledger after updating [feature evidence](feature-evidence.json). "
        "A proof link and exact revision are required to count a new implementation. "
        "Only independent review and the ledger change acceptance.",
        "",
        "```sh",
        "git fetch origin v0.1.0/ledger",
        "python3 -B docs/v0.1.0/feature_progress.py",
        "python3 -B docs/v0.1.0/feature_progress.py --check",
        "```",
        "",
    ])
    return "\n".join(lines)


if __name__ == "__main__":
    path = ROOT / "FEATURES.md"
    report = render()
    if sys.argv[1:] == ["--check"]:
        if path.read_text() != report:
            raise SystemExit("Feature page is stale")
    elif not sys.argv[1:]:
        path.write_text(report)
    else:
        raise SystemExit("Expected --check or no arguments")
