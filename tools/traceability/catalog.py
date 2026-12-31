"""Read inherited requirements from pinned blobs, never the mutable checkout."""
import hashlib
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[2]
DOCS = "docs/v0.1.0"
EVIDENCE = f"{DOCS}/evidence"
AUDIT = f"{EVIDENCE}/0.0.10"
CORPUS = "bench/v010/failure-corpus"
BASE = "6788a5b27a52cc5809d277e7c8baacfcb5461771"
ISSUES = ROOT / DOCS / "traceability/issues.json"


def require(value, why):
    if not value:
        raise ValueError(why)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def encode(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def files(commit):
    require(re.fullmatch("[0-9a-f]{40}", commit), "use a full commit SHA")
    require(git("rev-parse", "--verify", commit + "^{commit}").decode().strip() == commit,
            "the candidate must be a commit, not a tag object")
    result = {}
    for line in git("ls-tree", "-rzt", commit).decode().split("\0"):
        if line:
            meta, path = line.split("\t", 1)
            result[path] = meta.split()[-1]
    return result


class Catalog:
    def __init__(self):
        self.tree = files(BASE)
        self.rows = {}
        self.plan = self.read_json(f"{DOCS}/plan.json")
        self.orders = {order["id"]: order for order in self.plan["orders"]}
        self.gates = {gate["id"]: gate for gate in self.plan["gates"]}

    def text(self, path):
        return git("show", f"{BASE}:{path}").decode()

    def read_json(self, path):
        return json.loads(self.text(path))

    def add(self, key, owner, title, source, need, *, control="", prior="", state="unmeasured"):
        require(key not in self.rows, f"duplicate obligation {key}")
        owners = owner.split() if isinstance(owner, str) else owner
        for item in owners:
            require(item in self.orders or item in self.gates or item == "doc:AGENTS.md",
                    f"{key} has unknown owner {item}")
        require(owners and need and title and source, f"missing obligation detail {key}")
        row = dict(id=key, owners=owners, title=title, source=source, required=need, initial=state)
        if prior:
            row["historical"] = prior
        if control:
            require(control in self.tree, f"{key}: absent control {control}")
            row.update(control=control, control_oid=self.tree[control])
        if not source.startswith("https://"):
            row["source_oid"] = self.tree[source.split("#")[0]]
        self.rows[key] = row

    def line(self, key, owner, path, number, text, need, **fields):
        self.add(key, owner, text, f"{path}#L{number}", need, **fields)


# Every test below is a concrete starting control. Its success alone does
# not discharge the broader contractual acceptance criteria in the plan.
CONTROLS = [
    "crates/slime-lower/tests/print_parity.rs",
    "fix_cli",
    "ticket03_no_silent_programs",
    "ticket04_editions",
    "crates/slime-lower/tests/s07_par_disjoint_writes.rs",
    "crates/slime-math/tests/l07_raised_bar_math.rs",
    "bench/v008/qualify.sh",
    "t02_recording_e2e",
    "tools/dist/check-kits.sh",
    "crates/slime-mir/tests/passes.rs",
    "b02_reuse_soundness",
    "builtins_table_verify",
    "ticket13_context_builtins",
    "ticket14_std_builtin_impls",
    "ticket15_everyday_ops",
    "ticket16_loop_any_list",
    "ticket17_multifile_abi",
    "ticket18_language_gaps",
    "ticket19_diagnostics_and_fuzz",
    "ticket20_net_security",
    "ticket21_http",
    "ticket22_real_json",
    "ticket23_c_interop",
    "ticket24_cross_compile",
    "bench/asset_3d/verify.mjs",
    "bench/v010/failure-corpus/check_everyday.py",
    "ticket27_net_wait",
    "ticket28_package",
]


def roadmap(c):
    plan = f"{DOCS}/plan.json"
    require(not c.plan["publication_authorized"], "distribution requires a separate owner decision")
    for i, ticket in enumerate(c.plan["inherited"], 1):
        number = ticket["number"]
        require(number == f"{i:02}", "ticket renumbering")
        test = CONTROLS[i-1]
        if "/" not in test:
            test = f"crates/slime-cli/tests/{test}.rs"
        c.add("ticket/" + number, ticket["owners"], ticket["title"], plan + "#inherited/" + number,
              ticket["proof"], control=test,
              prior="Prior Linux aggregate has no per-ticket verdicts. Recheck all 28.")
    for key, order in c.orders.items():
        c.add("order/" + key, key, order["title"], f"{DOCS}/" + order["brief"], order["proof"])
        c.rows["order/" + key].update(needs=order["needs"], gates=order["review_gates"],
                                      inherited=order.get("inherited", []))
        for i, item in enumerate(order.get("external", []), 1):
            c.add(f"external/{key}/{i}", key, item["what"], plan + "#orders/" + key,
                  order["proof"], state="needs-" + item["kind"])
    for key, gate in c.gates.items():
        c.add("gate/" + key, key, gate["metric"], plan + "#gates/" + key,
              {"required": gate["required"], "stretch": gate["moonshot"]})
    for group_id, (group, entries) in enumerate(c.plan["coverage"].items(), 1):
        for i, entry in enumerate(entries, 1):
            owners = entry["places"]
            c.add(f"coverage/{group_id:02}/{i:03}", owners, entry["item"],
                  f"{plan}#coverage/{group_id}/{i}",
                  "Obtain item-specific evidence under each linked order or scorecard row.",
                  prior=group)
    for item in json.loads(ISSUES.read_bytes()):
        for claim in item["claims"]:
            routing, title = claim.split(" | ")
            case, owners = routing.split()
            key = f"issue/{item['number']}/{case}"
            c.add(key, owners.split(","), title, item["source"],
                  "Reproduce this finding and check the corresponding positive and negative cases.",
                  prior={k: v for k, v in item.items() if k != "claims"})
    c.add("distribution/public", "Q10", "Public release, tags, publishing and deployment",
          "AGENTS.md", "Obtain a separate owner decision. Local installation never authorizes publication.",
          state="unauthorized")


def checks(c):
    path = f"{DOCS}/baseline.json"
    baseline = c.read_json(path)
    for budget in baseline["release_budgets"]:
        c.add("budget/" + budget["id"], "R01 Q09", budget["source"], path + "#release_budgets", budget)
    for n, line in enumerate(c.text("tools/ci.sh").splitlines(), 1):
        if match := re.match(r"^#\s+(\d+)\. (.+)", line):
            c.line("ci/" + match[1].zfill(2), "R19 Q09", "tools/ci.sh", n, match[2],
                   "Run this original CI step on the exact build and retain its own result.")
    ci = baseline["ci"]
    for job in ci["expected_jobs"]:
        c.add(f"host-job/{job}", "R19 Q09", job, path + "#ci", {
            "minimum": ci["minimum_counts"].get(job, {}),
            "steps": ci["required_steps"].get(job, []),
            "expected": "success on the candidate with the original step results and artifact digests",
        }, control="tools/ci_result.mjs")
    for key in ("promotion_gate", "manual_linux_qualification"):
        c.add(f"host-job/{key}", "R19 Q09", key, path + "#ci", ci[key])
    for case in ci["expected_skips"]:
        c.add("ignored/" + case["name"], "R19", case["name"], path + "#ci/expected_skips",
              "Record the exact reason and a separate result or open decision.", prior=case["reason"],
              state="ignored")
    for i, rec in enumerate(baseline["original_results"]["local_baseline_commands"], 1):
        c.add(f"baseline/{i}", "R01 R19", rec["command"], path + "#original_results",
              rec["expected"], prior={k: rec[k] for k in ("exit_code", "build_commit", "log_sha256")})
    path = "bench/evaluation/register.json"
    register = c.read_json(path)
    for family in ("hosts", "peers", "workloads", "comparison_references"):
        for name, row in register[family].items():
            c.add(f"evaluation/{family}/{name}", "Q01 Q03", name, path + "#" + family, row)
    for host in register["hosts"]:
        for peer in register["peers"]:
            for workload in register["workloads"]:
                c.add(f"trial/{host}/{peer}/{workload}", "Q03 A19", f"{peer} on {host}, {workload}",
                      path + "#workloads", "Keep the peer revision, host, input digest, budgets and every attempt.",
                      state="trial-pending")
    for n, line in enumerate(c.text("docs/v0.0.8-roadmap.md").splitlines(), 1):
        if line.startswith("- [ ] ") or line.startswith("- [x] "):
            title = line[6:]
        elif n in (*range(108, 114), *range(252, 261), *range(268, 277),
                   *range(297, 303), *range(353, 359), *range(398, 406)) and line.startswith("| "):
            title = line.split("|")[1].strip()
        else:
            continue
        c.line(f"v008/{n}", "Q07 Q09", "docs/v0.0.8-roadmap.md", n, title,
               line, state="trial-pending" if 290 <= n <= 304 else "unmeasured")
    path = "docs/v0.0.8-report.md"
    for n, line in enumerate(c.text(path).splitlines(), 1):
        if 49 <= n <= 56:
            c.line(f"v008-result/{n}", "Q07 Q09", path, n, line.split("|")[1].strip(),
                   "Reproduce this gate on the candidate.", prior=line.split("|")[2].strip())
        elif 60 <= n <= 65:
            c.line(f"v008-gap/{n}", "Q07 Q09", path, n, line[2:],
                   "Resolve the recorded environment or study limitation.", state="historical-gap")


def historical(c):
    path = f"{EVIDENCE}/orders/R19/README.md"
    repairs = {}
    for n, line in enumerate(c.text(path).splitlines(), 1):
        if not line.startswith("| ") or not (75 <= n <= 99 or n >= 178):
            continue
        name, cause, revision = line[2:-2].split(" | ")
        name = name.strip(chr(96))
        if n <= 99:
            repairs[name] = {"cause": cause, "record": f"{path}#L{n}"}
        else:
            c.line(f"windows/{n}", "R19", path, n, name,
                   "Recheck on Windows with the same assertions and named toolchain.",
                   prior={"cause": cause, "repair": revision}, state="historical-repair")
    mac, linux = set(), set()
    path = f"{AUDIT}/workspace.txt"
    for n, line in enumerate(c.text(path).splitlines(), 1):
        if match := re.fullmatch(r"(slime-\S+) (\S+\.rs)  (.+)", line):
            package, file, case = match.groups()
            if " ... ignored" in case:
                c.line(f"mac-ignore/{n}", "R19", path, n, case,
                       "Document the exclusion and a separate run.", state="ignored")
                continue
            mac.add(case)
            c.line(f"mac/{n}", "R19", path, n, case, "Rerun this test on macOS arm64.",
                   control=f"crates/{package}/{file}", prior=repairs[case], state="historical-failure")
    path = f"{AUDIT}/linux-workspace.md"
    for n, line in enumerate(c.text(path).splitlines(), 1):
        if line.startswith("| " + chr(96)):
            case, cause = line[2:-2].split(" | ")
            case = case.strip(chr(96))
            linux.add(case)
            c.line(f"linux/{n}", "R19", path, n, case, "Rerun this test on Linux with its prerequisites.",
                   prior={**repairs[case], "linux": cause}, state="historical-failure")
    require(len(mac) == 21 and len(linux) == 24 and mac | linux == set(repairs),
            "host lists do not reconcile with the R19 repair ledger")
    c.add("missing/linux-programs", "R02 R19", "12 of 257 Linux test programs failed without names",
          f"{EVIDENCE}/orders/R19/README.md#L101", "Recover the 12 original IDs and inputs before comparison.",
          state="missing-original")
    c.add("missing/linux-verdicts", "R02 Q07", "16 passed, 10 incomplete and two failed without ticket IDs",
          f"{AUDIT}/README.md#L39", "Recover the old per-ticket verdicts. Do not infer them from aggregate counts.",
          state="missing-original")
    for n, line in enumerate(c.text(f"{AUDIT}/recheck.txt").splitlines(), 1):
        outcome, detail = line.split(" ", 1)
        c.line(f"recheck/{n}", "R02 R19", f"{AUDIT}/recheck.txt", n, detail,
               "Repeat the exact original control on the same engine. Rejections are check-only.",
               prior=outcome, state="historical-failure" if outcome == "FAIL" else "unmeasured")
    path = f"{CORPUS}/manifest.json"
    for case in c.read_json(path)["cases"]:
        c.add("corpus/" + case["id"], "R02 R19", case["id"], path + "#cases/" + case["id"],
              {"mode": case["kind"], "expect": case["expected"]}, prior=case["baselines"],
              control=f"{CORPUS}/" + case["path"])
    path = f"{CORPUS}/inventory/linux_ownership_inventory.json"
    for missing in c.read_json(path)["missing"]:
        c.add("missing/" + missing["source"], "R02 L02", missing["kind"], path + "#missing",
              missing, state="missing-original")
    path = f"{CORPUS}/inventory/duplicates.json"
    pairs = c.read_json(path)["paired_move_controls"]
    c.add("ownership/paired", "R02 L02 A02", "144 paired moves", path + "#paired_move_controls",
          pairs, control=pairs["path"])
    path = f"{CORPUS}/inventory/everyday_sets.json"
    sets = c.read_json(path)["sets"]
    for i in range(1, sets["original_16"]["expected"] + 1):
        c.add(f"missing/everyday/{i:02}", "R02 A04", f"Original everyday input {i:02}",
              path + "#sets/original_16", sets["original_16"]["description"], state="missing-original")
    results = {line.split("]")[1].split()[0]: line for line in c.text(f"{AUDIT}/everyday.txt").splitlines()
               if line.startswith("[")}
    for key in ("reconstructed_original_16", "new_24"):
        for entry in sets[key]["entries"]:
            c.add("everyday/" + entry["id"], "R02 L09 A04", entry["prompt"],
                  path + "#sets/" + key + "/" + entry["id"], entry, prior=results[entry["id"]],
                  control="bench/v009/everyday/" + entry["path"])


def platforms(c):
    path = f"{EVIDENCE}/orders/P08/target-matrix.json"
    for target in c.read_json(path)["targets"]:
        name = target["id"]
        c.add("target/" + name, "P08 Q04", name, path + "#targets/" + name, target,
              control="crates/slime-llvm/tests/p08_targets.rs",
              state="unsupported" if target["tier"] == "planned" else "requires-host")
        for capability, enabled in target["capabilities"].items():
            c.add(f"capability/{name}/{capability}", "D06 P08 Q04", f"{name} / {capability}",
                  path + "#targets/" + name + "/capabilities",
                  "Verify the positive and denial paths on target." if enabled
                  else "Verify explicit unsupported diagnosis and absence of a host fallback.",
                  prior={"descriptor_enabled": enabled}, state="requires-host" if enabled else "unsupported")
    # Old support and availability statements remain visible even where
    # current target descriptors differ. Do not turn generation into execution.
    tables = [
        ("docs/v0.3-platforms.md", "platform", "P08 Q04", [*range(9, 14), *range(19, 23)]),
        ("docs/security/promises.md", "safety", "P02 Q02", range(9, 18)),
        ("docs/spec/04-capabilities-and-worlds.md", "language", "L01 T03",
         [*range(13, 23), *range(34, 40), *range(170, 177), *range(254, 257)]),
        ("docs/spec/05-interop-and-budgets.md", "interop", "P04 B05",
         [*range(11, 14), *range(58, 65)]),
    ]
    for path, group, owners, numbers in tables:
        lines = c.text(path).splitlines()
        for n in numbers:
            text = lines[n-1]
            require(text.startswith("| "), f"expected table {path}:{n}")
            c.line(f"{group}/{n}", owners, path, n, text.split("|")[1].strip(), text)
    path = "bench/v008/qualify.sh"
    for n, line in enumerate(c.text(path).splitlines(), 1):
        command = line.strip()
        if re.match(r"(node|python3|bash|cargo|npm|make) ", command):
            c.line(f"qualification/{n}", "R19 Q09", path, n, command.split("|")[0].strip(),
                   "Retain original prerequisites, flags and mode. Verify the full receipt under the same commit.",
                   control="bench/v008/verify/receipt.py")


def build():
    c = Catalog()
    roadmap(c)
    checks(c)
    historical(c)
    platforms(c)
    return c.rows
