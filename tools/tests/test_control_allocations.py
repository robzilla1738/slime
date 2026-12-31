"""Exercise the Linux allocation preflight and its terminal receipt conditions offline."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import yaml

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "bench/v008/cases"))
import record_perf_controls as controls

WORKFLOWS = ROOT / ".github/workflows"
JOBS = yaml.safe_load((WORKFLOWS / "linux-control-shard.yml").read_text())["jobs"]
CPU = dict(logical_cpus=4, vendor_id="GenuineIntel", cpu_family="6",
           model="143", model_name="Intel Xeon", stepping="8")


class ControlAllocationReview(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.matrix = self.root / "inputs.json"
        self.pilots = self.root / "controls-pilots/inputs.json"
        self.pilots.parent.mkdir()
        for path in (self.matrix, self.pilots):
            path.write_text(json.dumps({"cpu": CPU}))

    def probe(self, runner, state, exit_code=0):
        # Execute the exact workflow conditional, replacing only its CPU probe.
        job = JOBS[f"runner{runner}"]
        step = next(s for s in job["steps"] if s.get("id") == "cpu")
        output = self.root / f"output-{runner}"
        script = 'python3() { echo "$RESULT"; return "$CODE"; }\n' + step["run"]
        result = subprocess.run(
            ["bash", "-c", script], capture_output=True, text=True,
            env={**os.environ, "FINAL_ALLOCATION": "", **job.get("env", {}),
                 "GITHUB_OUTPUT": str(output), "RESULT": state, "CODE": str(exit_code)},
        )
        return result.returncode, output.read_text().strip() if output.exists() else ""

    def test_exhausted_allocation_is_a_terminal_failure(self):
        self.assertEqual(len(JOBS), 12)
        for i in range(1, 12):
            self.assertEqual(self.probe(i, "different"), (0, "state=different"))
            successor = JOBS[f"runner{i + 1}"]
            self.assertEqual(successor["needs"], f"runner{i}")
            self.assertEqual(successor["if"], f"needs.runner{i}.outputs.state == 'different'")
        self.assertEqual(self.probe(12, "different"), (1, ""))

    def test_only_present_well_formed_cpu_differences_are_retryable(self):
        with mock.patch.object(controls, "cpu_identity", return_value=CPU):
            self.assertTrue(controls.runner_matches(self.root))
        with mock.patch.object(controls, "cpu_identity", return_value={**CPU, "model": "173"}):
            self.assertFalse(controls.runner_matches(self.root))
            self.pilots.write_text(json.dumps({"cpu": {**CPU, "model": "173"}}))
            with self.assertRaises(ValueError):
                controls.runner_matches(self.root)
            self.matrix.write_text("{")
            with self.assertRaises(ValueError):
                controls.runner_matches(self.root)
        self.assertEqual(self.probe(1, "different", 2), (2, ""))
        self.assertEqual(self.probe(2, "unknown"), (1, ""))

    def test_invalid_cpu_fields_do_not_request_more_runners(self):
        with mock.patch.object(controls, "cpu_identity", return_value=CPU):
            for field, bad in [("logical_cpus", True), ("stepping", " "),
                               ("cpu_family", "unknown"), ("model", "not a number")]:
                with self.subTest(field=field):
                    for path in (self.matrix, self.pilots):
                        path.write_text(json.dumps({"cpu": {**CPU, field: bad}}))
                    with self.assertRaises(ValueError):
                        controls.runner_matches(self.root)

    def test_measurement_or_upload_failure_cannot_retry_or_lose_status(self):
        for i, job in enumerate(JOBS.values(), 1):
            self.assertEqual(self.probe(i, "matched"), (0, "state=matched"))
            self.assertEqual(job["outputs"]["state"], "${{ steps.cpu.outputs.state }}")
            measure, data, record, receipt = job["steps"][-4:]
            for step in (measure, data):
                self.assertEqual(step["if"], "steps.cpu.outputs.state == 'matched'")
                self.assertFalse(step.get("continue-on-error", False))
            self.assertEqual(data["with"]["if-no-files-found"], "error")
            for step in (record, receipt):
                self.assertEqual(step["if"], "always() && steps.cpu.outputs.state == 'matched'")
                self.assertFalse(step.get("continue-on-error", False))
            self.assertEqual(record["env"]["JOB_STATUS"], "${{ job.status }}")
            self.assertIn("--out " + receipt["with"]["path"], record["run"])
            self.assertEqual(receipt["with"]["name"], "ci-job-controls-${{ inputs.shard }}")
            self.assertEqual(receipt["with"]["if-no-files-found"], "error")

    def test_linux_receipt_binds_the_measured_shard_even_if_upload_fails(self):
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        ci = ["node", "tools/ci_result.mjs"]
        for measurement, status in [(0, "success"), (19, "failure"), (0, "failure")]:
            with self.subTest(measurement=measurement, status=status):
                out = self.root / f"{measurement}-{status}"
                env = {**os.environ, "CI_RESULT_DIR": str(out), "TESTED_COMMIT": head,
                       "GITHUB_SHA": head, "GITHUB_RUN_ID": "123", "GITHUB_RUN_ATTEMPT": "2",
                       "RUNNER_OS": "Linux", "JOB_STATUS": status}
                result = subprocess.run(
                    [*ci, "run", "--job", "controls-6", "--label", "controls",
                     "--", sys.executable, "-c", f"raise SystemExit({measurement})"],
                    env=env, cwd=ROOT, capture_output=True,
                )
                self.assertEqual(result.returncode, measurement)
                subprocess.run([*ci, "record", "--job", "controls-6"], cwd=ROOT,
                               env=env, capture_output=True, check=True)
                receipt = json.loads((out / "controls-6.json").read_text())
                self.assertEqual(receipt["commit"], head)
                self.assertTrue(receipt["commit_matches"])
                self.assertEqual(receipt["run_attempt"], "2")
                self.assertEqual(receipt["status"], status)
                self.assertEqual(receipt["counts"]["steps_recorded"], 1)
                self.assertEqual(receipt["counts"]["steps_failed"], int(measurement != 0))


if __name__ == "__main__":
    unittest.main()
