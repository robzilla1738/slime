"""Compare a locked TS/Jest project's full set of test names and results with Slime."""
from collections import Counter
import json
from pathlib import Path
import subprocess
import sys
import tempfile


def compare(project, port, slime):
    def run_json(*argv):
        return json.loads(subprocess.check_output(argv, cwd=project))

    config = run_json("node", "node_modules/typescript/bin/tsc", "--showConfig")
    files = {project / name for name in config["files"]}
    source = project / "src"
    assert files and files == set(source.rglob("*.ts")), "project source set differs from src"
    reference = run_json("node", "node_modules/jest/bin/jest.js", "--runInBand", "--json")
    assert reference["numTotalTests"] == reference["numPassedTests"] > 0
    names = Counter(
        " / ".join([*case["ancestorTitles"], case["title"]])
        for suite in reference["testResults"]
        for case in suite["assertionResults"]
    )
    with tempfile.TemporaryDirectory() as folder:
        report = run_json(port, "pkg", "ts", source, "-o", folder, "--json")
        assert report["files_total"] == len(files) and report["parse_errors"] == 0, report
        assert report["prod_fns_total"] == report["prod_fns_clean"] > 0, report
        assert report["test_fns_total"] == report["test_fns_clean"] == sum(names.values()), report
        assert not report["diag_counts"], report
        result = run_json(slime, "test", folder, "--backend", "jit", "--no-record", "--offline", "--json")
        observed = Counter(t["name"] for t in result["tests"] if t["passed"])
        assert observed == names, (names - observed, observed - names)
        assert result["failed"] == 0 and result["executed"] == reference["numTotalTests"]
        print(report["prod_fns_clean"], "functions,", result["executed"], "matching tests")
        print(sum(f.stat().st_size for f in Path(folder).rglob("*.slime")), "source bytes")
        print(result["elapsed_ms"], "ms JIT")


if __name__ == "__main__":
    compare(*[Path(x).resolve() for x in sys.argv[1:]])
