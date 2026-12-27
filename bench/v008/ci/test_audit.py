"""Synthetic protocol controls only. No live CI or scheduling authority."""
import json
import tempfile
import unittest
from pathlib import Path

import audit

ROOT = Path(__file__).resolve().parents[3]
POLICY = (ROOT / audit.POLICY).read_bytes()
WORKFLOW = (ROOT / audit.WORKFLOW).read_bytes()
GRAPH = audit.tomllib.loads(POLICY.decode())["jobs"]
PLANNER = audit.digest(b"synthetic planner")


def synthetic_source(pair):
    return [f"docs/{pair['run_id']}.md"], POLICY, WORKFLOW


def synthetic_row(run):
    control = run > 100
    base = run - 100 if control else run + 200
    pair = dict(candidate=f"{run:040x}", base=f"{base:040x}", run_id=run, attempt=1, release=run == 99,
                workflow_sha256=audit.digest(WORKFLOW), policy_sha256=audit.digest(POLICY))
    paths = synthetic_source(pair)[0]
    full = run == 100
    selected = sorted(GRAPH) if full else ["compiler", "docs"]
    jobs = []
    for name, spec in GRAPH.items():
        reasons = []
        if name in selected:
            reasons = ["full suite" if full else "input: " + paths[0]]
        jobs.append(dict(id=name, needs=sorted(spec.get("needs", [])), reasons=reasons,
                         action="run" if reasons else "unaffected"))
    plan = dict(candidate=pair["candidate"], base=pair["base"], historical_projection=False,
                assumed_changed=[], shadow_only=True, summary_required=True, dirty=False,
                schema_version=1, changed=paths, required=selected, jobs=jobs,
                full=full, fallback_reasons=["cargo unavailable"] if full else [])
    ready = 1_700_000_000_000 + run * 100_000
    provider = {}
    for name in audit.GROUPS:
        failure = control and name == "linux"
        start = ready + (60000 if name == "wasm-determinism" else 0)
        provider[name] = dict(candidate=pair["candidate"], run_id=run, attempt=1, completed=True,
                              result="failure" if failure else "success", failed_checks=["docs"] if failure else [],
                              start_ms=start, end_ms=start + 60000, cache_ms=1000)
    summary = dict(candidate=pair["candidate"], run_id=run, attempt=1, unconditional=True, end_ms=ready + 120000,
                   result="failure" if control else "success")
    row = dict(**pair, planner_sha256=PLANNER, plan=plan, full_suite=True, jobs=provider,
               ready_ms=ready, planned_ms=ready + 600, summary=summary)
    if control:
        pair["seed"] = dict(mutation_sha256=audit.digest(str(run).encode()),
                            producer="compiler", consumer="docs", job="linux")
    return pair, row


def write(path, data):
    raw = json.dumps(data).encode()
    if not path.exists() or path.read_bytes() != raw:
        path.write_bytes(raw)
    return audit.digest(raw)


class SyntheticAudit(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.manifest = Path(folder.name) / "synthetic.json"
        pairs, self.rows = [], []
        for run in range(1, 121):
            pair, row = synthetic_row(run)
            pairs.append(pair)
            self.rows.append(row)
        self.data = dict(kind="synthetic", schema="slime-ci-shadow/1", planner_sha256=PLANNER,
                         reviewed_ms=1_700_100_000_000, expires_ms=4_102_444_800_000,
                         weights={"linux": 1, "macos": 4, "windows-msvc": 2, "wasm-determinism": 1},
                         pairs=pairs)

    def check(self, force=False):
        for pair, row in zip(self.data["pairs"], self.rows):
            pair["sha256"] = write(self.manifest.parent / (pair["candidate"] + ".json"), row)
        anchor = write(self.manifest, self.data)
        return audit.audit(self.manifest, anchor, PLANNER, force, source=synthetic_source, synthetic=True)

    def test_projection_costs_and_disable_switch(self):
        report = self.check()
        self.assertEqual(report["kind"], "synthetic")
        self.assertFalse(report["skips_authorized"])
        self.assertFalse(report["misses"])
        self.assertEqual(report["controls"], 20)
        m = report["metrics"]
        self.assertEqual(m["full_minutes"], 800)
        self.assertAlmostEqual(m["projected_minutes"], 98 * 5 + 2 * 8 + 1)
        self.assertAlmostEqual(m["cache_minutes"], 800 / 60)
        self.assertAlmostEqual(m["fallback_fraction"], .02)
        self.assertEqual(m["wall_seconds"]["median"], 120)
        self.assertEqual(m["projected_wall_seconds"]["median"], 60.6)
        self.assertAlmostEqual(self.check(True)["metrics"]["projected_minutes"], 801)

    def test_observes_omitted_failure(self):
        self.rows[50]["jobs"]["windows-msvc"].update(result="failure", failed_checks=["windows-msvc"])
        self.rows[50]["summary"]["result"] = "failure"
        self.assertEqual(self.check()["misses"], {self.rows[50]["candidate"]: ["windows-msvc"]})

    def test_synthetic_artifacts_refused_by_provider_entrypoint(self):
        report = self.check()
        with self.assertRaisesRegex(ValueError, "synthetic"):
            audit.audit(self.manifest, report["manifest_sha256"], PLANNER)
        with self.assertRaisesRegex(ValueError, "digest"):
            audit.audit(self.manifest, "0" * 64, PLANNER)

    def test_macos_short_load_is_not_hidden_by_selected_host(self):
        # A docs-only prediction already retains the Mac runner. It still
        # missed a failure if it would have omitted the W5 check on that host.
        row = self.rows[50]
        row["jobs"]["macos"].update(result="failure", failed_checks=["order-service"])
        row["summary"]["result"] = "failure"
        self.assertEqual(self.check()["misses"], {row["candidate"]: ["macos"]})
        self.assertEqual(self.check(force=True)["misses"], {})

    def test_refusals(self):
        for label, mutate in [
            ("unpaired", lambda d, r: d["pairs"].pop()),
            ("dirty", lambda d, r: r["plan"].update(dirty=True)),
            ("replay", lambda d, r: r["plan"].update(historical_projection=True)),
            ("expired", lambda d, r: d.update(expires_ms=1)),
            ("wrong candidate", lambda d, r: r["plan"].update(candidate="a" * 40)),
            ("missing job", lambda d, r: r["jobs"].pop("macos")),
            ("skipped", lambda d, r: r["jobs"]["linux"].update(result="skipped")),
            ("wrong attempt", lambda d, r: r["jobs"]["linux"].update(attempt=2)),
            ("wrong summary run", lambda d, r: r["summary"].update(run_id=200)),
            ("no unconditional summary", lambda d, r: r["summary"].update(unconditional=False)),
            ("wrong cache", lambda d, r: r["jobs"]["linux"].update(cache_ms=65000)),
            ("stale workflow", lambda d, r: r.update(workflow_sha256="0" * 64)),
            ("late plan", lambda d, r: r.update(planned_ms=r["ready_ms"]+61000)),
            ("duplicate seed", lambda d, r: d["pairs"][-1].update(seed=d["pairs"][-2]["seed"])),
            ("wrong downstream", lambda d, r: d["pairs"][-1]["seed"].update(producer="site")),
        ]:
            with self.subTest(label=label):
                data, rows = self.data, self.rows
                self.data, self.rows = json.loads(json.dumps([data, rows]))
                mutate(self.data, self.rows[0])
                with self.assertRaises(ValueError):
                    self.check()
                self.data, self.rows = data, rows


if __name__ == "__main__":
    unittest.main()
