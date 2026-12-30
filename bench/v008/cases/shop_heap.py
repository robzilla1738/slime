"""Known-size native Shop allocation controls. No production source is changed."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import tempfile

from heap import verify_companion
from native_matrix import check, retain
from shop import APP, HERE, ROOT, demo

METRICS = ("allocations", "allocated_bytes", "peak_live_bytes", "peak_new_live_bytes", "new_live_end_bytes")
REQUESTS = ("A", "B", "A_retry", "probe_invalid")
# trigger, transient bytes, retained lengths. Independent of observed counters.
CONTROLS = {
    "A_retry": ("m.retried > 0u64 && reply.status == 201u32", 8191, tuple(range(11, 34))),
    "probe_invalid": ("reply.status == 409u32", 4093, tuple(range(37, 54))),
}


def inject(source, condition, transient, retained):
    """Finish a short-lived copy, then hold independent strings through ResponseSent."""
    old_import = "use std.http.{read_request_buffered, write_response_to_stream, HttpServerOptions, HttpServerResp, HttpError}"
    new_import = "use std.http.{read_request_buffered, status_reason_str, HttpServerOptions, HttpServerResp, HttpError}"
    write = "let _ = write_response_to_stream(mut stream, resp, false, 1000u64)"
    marker = "                    " + write
    assert source.count(old_import) == 1, "Review the Shop std.http import"
    assert source.count(marker) == 1, "Review the Shop response boundary"
    send_wire = [
        "let mut off = 0usize",
        "let data = wire.as_slice()",
        "while off < data.len() {",
        "    match stream.write(data[off..data.len()], write_dl) {",
        "        Ok(0usize) => { off = data.len() }",
        "        Ok(n) => { off = off + n }",
        "        Err(_) => { off = data.len() }",
        "    }",
        "}",
    ]
    inner = [f"if {condition} {{",
             '    let burst = String.from("' + 't' * transient + '")',
             '    let _ = burst.as_str()',
             '}',
             f'if {condition} {{']
    for index, length in enumerate(retained):
        inner.append(f'    let held{index} = String.from("{"r" * length}")')
    inner.extend("    " + line for line in send_wire)
    for index in range(len(retained)):
        inner.append(f'    let _ = held{index}.as_str()')
    inner.extend(["} else {", *("    " + line for line in send_wire), "}"])
    lines = [
        "let write_dl = Clock.deadline_after_ns(1000u64 * 1000000u64)",
        "match Http.encode_response(resp.status, status_reason_str(resp.status), resp.content_type.as_str(), resp.extra_headers.as_str(), resp.body.as_slice(), false) {",
        "    Ok(wire) => {",
        *("        " + line for line in inner),
        "    }",
        "    Err(_) => {}",
        "}",
    ]
    return source.replace(old_import, new_import, 1).replace(
        marker, "\n".join("                    " + line for line in lines), 1)


def predict(baseline, request, transient, retained):
    rows = [dict(row) for row in baseline]
    row = rows[REQUESTS.index(request)]
    end = row["live_end_bytes"]
    row["allocations"] += 1 + len(retained)
    row["allocated_bytes"] += transient + sum(retained)
    row["peak_live_bytes"] = max(row["peak_live_bytes"], end + transient, end + sum(retained))
    row["live_end_bytes"] += sum(retained)
    new_end = row["new_live_end_bytes"]
    row["peak_new_live_bytes"] = max(row["peak_new_live_bytes"], new_end + transient, new_end + sum(retained))
    row["new_live_end_bytes"] += sum(retained)
    return rows


def run(slime, work):
    source = (APP / "server/main.slime").read_text()
    contract = HERE / "shop.contract"
    template = contract.read_text()
    assert source.count(demo.RETRY_ORIG) == 1
    broken = demo._build_native_variant(slime, source.replace(demo.RETRY_ORIG, demo.BROKEN_BODY),
                                        work / "broken", "shop", True)
    archive = demo.step_2_capture_faulty_native(broken, APP / "record-native.toml", work)
    incident = retain(slime, archive, contract, work)
    check(slime, archive, contract, incident, broken, 1, "A_retry", 12000)
    healthy = demo._build_native_variant(slime, source, work / "healthy", "shop", True)
    plain = demo._build_native_variant(slime, source, work / "plain", "shop", False)

    def measure(binary):
        report = check(slime, archive, contract, incident, binary, 0)
        data = report["slime_heap"]
        assert data["complete"] and data["gap"] is None
        assert data["scope"] == "native_process_slime_heap_request_start_through_response_sent"
        rows = data["requests"]
        assert tuple(row["request_id"] for row in rows) == REQUESTS
        assert all(type(row[k]) is int and row[k] >= 0 for row in rows
                   for k in (*METRICS, "live_start_bytes", "live_end_bytes"))
        return rows

    baseline = measure(healthy)
    assert len({row["live_start_bytes"] for row in baseline}) == 1, baseline
    limits = {key: max(r[key] for r in baseline) for key in METRICS}
    assert all(limits.values())
    controls = {}
    for request, (condition, transient, retained) in CONTROLS.items():
        expected = predict(baseline, request, transient, retained)
        changed = inject(source, condition, transient, retained)
        binary = demo._build_native_variant(slime, changed, work / request, "shop", True)
        actual = measure(binary)
        assert actual == expected, (request, actual, expected)
        controls[request] = (binary, expected)

    def policy(metric, limit):
        path = work / f"shop-{metric}-{limit}.contract"
        path.write_text(template.replace("[contract]", f"[contract]\nmax_request_{metric} = {limit}"))
        return path, retain(slime, archive, path, work)

    for metric, limit in limits.items():
        exact, case = policy(metric, limit)
        passed = check(slime, archive, exact, case, healthy, 0)
        assert passed["slime_heap"]["requests"] == baseline
        for request, (binary, rows) in controls.items():
            measured = rows[REQUESTS.index(request)][metric]
            assert measured > limit, "control no longer crosses the healthy limit"
            fail = check(slime, archive, exact, case, binary, 1, request, measured)
            assert fail["slime_heap"]["requests"] == rows
            assert fail["error_code"] == "E_REQUEST_HEAP_BUDGET"
            assert fail["first_wrong_effect"]["metric"] == metric and fail["expected"] == limit
        if metric in ("allocations", "peak_new_live_bytes", "new_live_end_bytes"):
            gap = check(slime, archive, exact, case, plain, 4)
            assert gap["missing_evidence"]
            for binary, code in [(healthy, 0), (plain, 4), (controls["A_retry"][0], 1),
                                 (controls["probe_invalid"][0], 1)]:
                verify_companion(slime, case, binary, code)
        lower, case = policy(metric, limit - 1)
        first = next(row["request_id"] for row in baseline if row[metric] == limit)
        fail = check(slime, archive, lower, case, healthy, 1, first, limit)
        assert fail["error_code"] == "E_REQUEST_HEAP_BUDGET"
        assert fail["first_wrong_effect"]["metric"] == metric and fail["expected"] == limit - 1
    return dict(schema="slime-shop-heap/1", compiler_sha256=sha256(slime.read_bytes()).hexdigest(),
                source_sha256=sha256(source.encode()).hexdigest(), baseline=baseline, limits=limits,
                controls={rid: dict(transient_bytes=CONTROLS[rid][1], held_lengths=CONTROLS[rid][2],
                                    verified_rows=rows) for rid, (_, rows) in controls.items()})


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="shop-heap-") as tmp:
        result = run(args.slime.resolve(), Path(tmp))
    if args.out:
        with args.out.open("x") as f:
            json.dump(result, f, indent=2)
    print("Verified Shop success, retry, rejection, scoped peaks and absent recording")
