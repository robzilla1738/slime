"""Reconcile expected outcomes by source, backend, and mode, independent of run order."""

DIAGNOSTICS = {
    "closed": ["E0407@4"], "trust": ["E0221@1", "E0221@2"],
    "lock": ["E_ALLOC_IN_NO_ALLOC@1"] * 2,
    "foreign": ["E_INDIRECT_IN_NO_ALLOC@2"], "provider": ["E_INDIRECT_IN_NO_ALLOC@1"],
    "move": ["E0407@4"], "borrow": ["E0404@3", "E0409@4"],
    "exclusive": ["E0406@2"], "origin": ["E0409@1"], "join": ["E0421@5"],
    "atomic": ["E0421@3"], "cancel": ["E0423@5", "E_LINEAR_UNCONSUMED@5", "E_LINEAR_UNCONSUMED@5"],
    "channel": ["E0425@1"], "export": ["E0611@2"], "floating": ["E0301@1"], "effect": ["E0315@2"],
}
RETURNS = dict(ownership=6, records=23, parallel=8, join=42, numbers=2147483647,
               closed=37, effect=25, export=17, delayed=13, entry=None)
HOST = ("vm", "jit", "native")


def require(condition, name):
    if not condition:
        raise ValueError(f"invalid semantic observation {name}")


def audit(report):
    pending = {}
    for row in report["checks"]:
        key = row["name"], row["backend"], row.get("mode", row.get("fn"))
        require(key not in pending, key)
        pending[key] = row

    def take(name, backend="check", mode=None):
        key = name, backend, mode
        require(key in pending, key)
        return pending.pop(key)

    def result(name, backend, mode, expected):
        row = take(name, backend, mode)
        require("result" in row and type(row["result"]) is type(expected) and row["result"] == expected,
                (name, backend, mode))
        return row

    diagnostics = {"reject/" + name: codes for name, codes in DIAGNOSTICS.items()}
    diagnostics["warning"] = ["W0401@1"]
    for name in report["sources"]:
        require(take(name)["diagnostics"] == diagnostics.get(name, []), name)
    require(diagnostics.keys() <= report["sources"].keys(), "missing diagnostic fixture")
    for case, expected in RETURNS.items():
        name = "pass/" + case
        for backend in HOST if case == "entry" else (*HOST, "wasm"):
            if case == "delayed" and backend == "wasm":
                require(take(name, backend)["refusal"] == "E0426", name)
                continue
            row = result(name, backend, None, expected)
            if backend != "wasm":
                require(row["stdout"] == ("51\n" if case == "entry" else ""), name)
    for case in ("child", "cancel", "overflow"):
        name = "trap/" + case
        for backend in (*HOST, "wasm"):
            row = take(name, backend)
            if case == "cancel" and backend == "wasm":
                require(row["refusal"] == "E0426", name)
            elif backend == "wasm":
                require(row["trap"] == "unreachable", name)
            else:
                require(("IntegerOverflow" if case == "overflow" else "Panic") in row["trap"], name)
                if backend != "native" and case != "overflow":
                    require(("DivideByZero" if case == "child" else "AssertFailed") in row["trap"], name)
    for backend in HOST:
        result("host/file", backend, "denied", 403)
        result("host/file", backend, "granted", 123)
    for backend in ("vm", "jit"):
        for mode in ("memory", "recorded", "mutated"):
            result("host/file", backend, mode, -6 if mode == "mutated" else 123)
        expected = {
            "vm": 'error: vm error: unresolved extern "c" symbol `toupper`',
            "jit": 'error: cranelift error: E_JIT_SHARED_LIBRARY: extern "c" symbol `toupper` requires a shared library path for Cranelift JIT',
        }
        require(take("host/ffi", backend, "libc")["refusal"] == expected[backend], backend)
    result("host/ffi", "native", "libc", 65)
    require(take("host/file", "wasm")["trap"] == "unreachable", "file on Wasm")
    require(take("host/ffi", "wasm")["refusal"] == "undefined symbol: toupper", "FFI on Wasm")
    for name, function, free in (
        ("reject/foreign", "process", False), ("reject/provider", "process", False),
        ("allocation", "ordinary", False), ("allocation", "clean", True), ("pass/effect", "probe", True),
    ):
        proof = take(name, "explain-allocation", function)["proof"]
        require(proof["target_fn"] == function and proof["allocation_free"] is free, (name, function))
    clean, changed, reverted = [take("dependency/" + step) for step in ("clean", "allocate", "revert")]
    require(clean["sha256"] == reverted["sha256"] != changed["sha256"]
            and clean["result"] == reverted["result"] == {"ok": True, "package": "mix", "packages": 2}
            and any(r["code"] == "E_ALLOC_IN_NO_ALLOC" for r in changed["result"]), "dependency change")
    require(not pending, list(pending))
