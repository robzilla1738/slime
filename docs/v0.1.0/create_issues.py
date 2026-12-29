#!/usr/bin/env python3
"""Make one GitHub issue per work order. Shows what it would do and changes nothing.

  python3 docs/v0.1.0/create_issues.py                 preview
  python3 docs/v0.1.0/create_issues.py --create        create labels, milestones and issues

Creating needs the project owner's word first, because the repository is public. It uses the `gh` command
signed in to GitHub. Running it again skips what is already there. The ledger, not the issues, decides who
works on what.
"""
import argparse
import json
from pathlib import Path
import subprocess
import time

ROOT = Path(__file__).resolve().parent
STAGES = {1: "Repair and prepare", 2: "Lay the foundations", 3: "Build the engines and services",
          4: "Build the products and prove them", 5: "Drive every target home and decide"}


def api(path, data=None):
    args = ["gh", "api", path] + (["-X", "POST", "--input", "-"] if data else [])
    run = subprocess.run(args, input=json.dumps(data) if data else None, capture_output=True, text=True)
    if run.returncode:
        raise SystemExit(f"GitHub said no to {path}: {run.stderr.strip()[-300:]}")
    return json.loads(run.stdout)


def every(path):
    found, page = [], 1
    while True:
        rows = api(f"{path}{'&' if '?' in path else '?'}per_page=100&page={page}")
        found += rows
        if len(rows) < 100:
            return found
        page += 1


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--create", action="store_true", help="really create them")
    parser.add_argument("--branch", default="v0.1.0/integration", help="branch the links point to")
    args = parser.parse_args()
    plan = json.loads((ROOT / "plan.json").read_text(encoding="utf-8"))
    slug = plan["repository"].split("github.com/")[1]
    base = f'{plan["repository"]}/blob/{args.branch}/docs/v0.1.0'
    labels = {"v0.1.0": "1d76db", **{f'lane: {lane["title"]}'[:50]: "5319e7" for lane in plan["lanes"].values()},
              **{f"needs: {kind}": "d93f0b" for kind in ("hardware", "people", "money")}}
    issues = []
    for job in plan["orders"]:
        text = [f'**Brief:** [{job["id"]}]({base}/work/{job["id"]}.md)', job["deliverable"], f'**Proof:** {job["proof"]}']
        if job["raise"]:
            text.append(f'**Raised bar:** {len(job["raise"])} stricter part(s) in the brief also apply.')
        if job["external"]:
            text.append("**Needs outside help to finish:** " + "; ".join(e["what"] for e in job["external"]) + ".")
        text.append("**Waits for:** " + (", ".join(job["needs"]) or "nothing"))
        text.append("Claim it with `python3 docs/v0.1.0/swarm.py claim`. Don't claim it here.")
        issues.append({"title": f'{job["id"]} · {job["title"]}', "body": "\n\n".join(text), "stage": job["stage"],
                       "labels": ["v0.1.0", f'lane: {plan["lanes"][job["lane"]]["title"]}'[:50],
                                  *sorted({f'needs: {e["kind"]}' for e in job["external"]})]})
    if not args.create:
        for issue in issues:
            print(f'{issue["title"]}  [{", ".join(issue["labels"][1:])}]  stage {issue["stage"]}')
        print(f"\nPreview only: {len(labels)} labels, {len(STAGES)} milestones and {len(issues)} issues. Nothing was created.")
        return
    have = {row["name"] for row in every(f"repos/{slug}/labels")}
    for name, color in labels.items():
        if name not in have:
            api(f"repos/{slug}/labels", {"name": name, "color": color})
    stones = {row["title"]: row["number"] for row in every(f"repos/{slug}/milestones?state=all")}
    for number, title in STAGES.items():
        title = f"v0.1.0 stage {number}: {title}"
        if title not in stones:
            stones[title] = api(f"repos/{slug}/milestones", {"title": title})["number"]
    known = {row["title"] for row in every(f"repos/{slug}/issues?state=all&labels=v0.1.0")}
    for issue in issues:
        if issue["title"] not in known:
            stage = issue.pop("stage")
            made = api(f"repos/{slug}/issues", {**issue, "milestone": stones[f"v0.1.0 stage {stage}: {STAGES[stage]}"]})
            print(made["html_url"])
            time.sleep(1.5)


if __name__ == "__main__":
    main()
