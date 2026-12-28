"""Check saved channel observations independently of the generator and compiler."""

import argparse
from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path
import re


RUNS = ("build", "vm", "jit", "native", "web-build", "wasm",
        "parked-build", "parked-vm", "parked-jit", "parked-native", "parked-web-build")
REFUSALS = {
    "parked-vm": (b"vm", b"the single-threaded VM"),
    "parked-web-build": (b"codegen", b"freestanding wasm32"),
}
WASM = "web-channels/web_channels.wasm"

# Independently reviewed program text, including each loop bound, payload,
# task body and the main function's order of calls. Never trust a source hash
# supplied only by the producer of the report.
SOURCE = {
    (4, "channels"): "e9d6b6f5f4a0aec63f36bd0c893aa7db2aa2c3611a21a41c04361cb820e10563",
    (4, "parked"): "06ccbb0c701327c0510a115df267fc2ce3630e44851da52483ddce7501d1b889",
    (64, "channels"): "8889026c6a3006983d44e6c2d2c7a5fcd607481b7364c4ef514f33f5d6630a2a",
    (64, "parked"): "d839437fef7805a89720160820c4f7a4a1579ede5915fcc22786234e67ad2490",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate report key")
    return result


def digest(data):
    return sha256(data).hexdigest()


def expected_case(i):
    return dict(index=i, start=i % 7, width=1 + (17 * i) % 113, step=1 + (7 * i) % 23,
                a=100 + i, b=400 + 3 * i, delayed=900 + 13 * i)


def predict(case):
    # Joining the producer contributes once. A closed queue still yields its
    # two buffered items in order. The empty parallel range contributes zero.
    start = case["start"]
    increments = sum(case["step"] for _ in range(start, start + case["width"]))
    return increments + case["delayed"] + 1000 * case["a"] + case["b"]


def check(report, files, compiler, smoke):
    require(report["schema"] == "slime-channel-conformance/1", "report schema")
    require(report["compiler_sha256"] == compiler, "compiler hash")
    require(report["smoke"] is smoke, "campaign mode")
    cases = [expected_case(i) for i in range(4 if smoke else 64)]
    # Direct dict equality would accept false for 0 and 1.0 for 1.
    require(json.dumps(report["cases"], sort_keys=True) == json.dumps(cases, sort_keys=True),
            "case parameters")
    output = "".join(f"{predict(case)}\n" for case in cases).encode()
    for stem, prefix in (("channels", ""), ("parked", "parked_")):
        source = files[f"{stem}.slime"]
        require(report[prefix + "source_sha256"] == digest(source), f"{stem} source hash")
        require(digest(source) == SOURCE[len(cases), stem], f"{stem} program")
        web = files[f"web-{stem}.slime"]
        require(report[prefix + "web_source_sha256"] == digest(web), f"web-{stem} source hash")
        functions = source.split(b"fn main()")[0]
        expected_web = re.sub(rb"fn (probe_\d+)\(", rb'@export("\1")\npub fn \1(', functions)
        require(web == expected_web, f"web-{stem} program")
        binary = files["native/channels" if stem == "channels" else "parked-native/parked"]
        require(binary and report[prefix + "native_sha256"] == digest(binary), f"{stem} binary")

    require(report["native_sha256"] != report["parked_native_sha256"], "distinct executables")
    module = files[WASM]
    require(report["wasm_sha256"] == digest(module), "Wasm hash")
    require(module.startswith(b"\x00asm\x01\x00\x00\x00"), "Wasm header")
    for i in range(len(cases)):
        name = f"probe_{i}".encode()
        require(bytes([len(name)]) + name + b"\x00" in module, f"missing Wasm function probe_{i}")
    require(set(report["runs"]) == set(RUNS), "backend coverage")
    for name in RUNS:
        run = report["runs"][name]
        refusal = name in REFUSALS
        require(type(run["exit_code"]) is int and run["exit_code"] == int(refusal), f"{name} exit")
        stdout, stderr = files[name + ".stdout"], files[name + ".stderr"]
        require(run["stdout_sha256"] == digest(stdout), f"{name} stdout hash")
        require(run["stderr_sha256"] == digest(stderr), f"{name} stderr hash")
        if refusal:
            stage, target = REFUSALS[name]
            reason = (b"error: " + stage + b" error: [E0426] Chan.recv_wait / Chan.send_wait require "
                      b"parked-task resumption, which is unavailable on " + target + b" (")
            require(not stdout and stderr.startswith(reason) and stderr.endswith(b")\n")
                    and stderr.count(b"\n") == 1, f"{name} refusal")
        elif not name.endswith("build"):
            require(stdout == output, f"{name} observations")


def negative_controls(report, files, compiler, smoke):
    def reject(label, altered, evidence=files):
        try:
            check(altered, evidence, compiler, smoke)
        except ValueError as error:
            require(str(error) == label, f"unrelated failure for {label} ({error})")
        else:
            raise ValueError(f"accepted altered {label}")

    reject("compiler hash", {**report, "compiler_sha256": ""})
    reject("campaign mode", {**report, "smoke": not smoke})
    altered = deepcopy(report)
    altered["cases"][0]["index"] = False
    reject("case parameters", altered)
    altered = deepcopy(report)
    del altered["runs"]["parked-native"]
    reject("backend coverage", altered)
    altered = deepcopy(report)
    altered["runs"]["native"]["exit_code"] = 1
    reject("native exit", altered)
    reject("channels binary", report, {**files, "native/channels": b""})
    reject("distinct executables", {**report, "parked_native_sha256": report["native_sha256"]},
           {**files, "parked-native/parked": files["native/channels"]})

    # Recompute hashes so invalid observations cannot fail on integrity alone.
    stripped = files["channels.slime"].replace(b"par for", b"for")
    reject("channels program", {**report, "source_sha256": digest(stripped)},
           {**files, "channels.slime": stripped})
    for stem, key in (("channels", "web_source_sha256"), ("parked", "parked_web_source_sha256")):
        path = f"web-{stem}.slime"
        omitted = files[path].replace(b'@export("probe_0")\n', b"")
        reject(f"web-{stem} program", {**report, key: digest(omitted)}, {**files, path: omitted})
    missing = files[WASM].replace(b"probe_0", b"wrong_0")
    reject("missing Wasm function probe_0", {**report, "wasm_sha256": digest(missing)},
           {**files, WASM: missing})
    for name in RUNS:
        if name.endswith("build") and name not in REFUSALS:
            continue
        altered = deepcopy(report)
        if name in REFUSALS:
            other = "parked-vm" if name == "parked-web-build" else "parked-web-build"
            wrong = files[other + ".stderr"]
            altered["runs"][name]["stderr_sha256"] = digest(wrong)
            reject(f"{name} refusal", altered, {**files, name + ".stderr": wrong})
        else:
            raw = files[name + ".stdout"].splitlines(keepends=True)
            raw[0], raw[1] = raw[1], raw[0]
            swapped = b"".join(raw)
            altered["runs"][name]["stdout_sha256"] = digest(swapped)
            reject(name + " observations", altered, {**files, name + ".stdout": swapped})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    require(not any((args.out / "web-parked").glob("*.wasm")), "unexpected parked Wasm module")
    names = ["channels.slime", "parked.slime", "native/channels", "parked-native/parked"]
    names.extend(("web-channels.slime", "web-parked.slime", WASM))
    names.extend(f"{run}.{stream}" for run in RUNS for stream in ("stdout", "stderr"))
    artifacts = {name: (args.out / name).read_bytes() for name in names}
    data = json.loads((args.out / "report.json").read_bytes(), object_pairs_hook=unique)
    compiler_hash = digest(args.slime.read_bytes())
    check(data, artifacts, compiler_hash, args.smoke)
    print(f"Verified {6 * len(data['cases'])} channel observations and parked VM and Wasm refusals")
    if args.self_test:
        negative_controls(data, artifacts, compiler_hash, args.smoke)
        print("Channel evidence tamper controls passed")
