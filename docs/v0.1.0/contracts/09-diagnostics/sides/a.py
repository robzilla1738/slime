#!/usr/bin/env python3
"""Side A for contract 09: locates diagnostic spans and emits canonical diagnostics."""
import json
import re
import sys

CODE = re.compile(r"^E[0-9]{4}$")
SEVERITIES = {"error", "warning", "note", "help"}
APPLICABILITY = {"machine-applicable", "maybe-incorrect", "has-placeholders"}


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def check_keys(obj, keys, what):
    if not isinstance(obj, dict) or sorted(obj.keys()) != sorted(keys):
        fail("E_DIAG_STRUCTURE", f"{what} must have keys {', '.join(sorted(keys))}")


def check_span(span, raw, what):
    check_keys(span, ["end", "start"], what)
    start, end = span["start"], span["end"]
    if (not isinstance(start, int) or isinstance(start, bool) or not isinstance(end, int) or isinstance(end, bool)
            or start < 0 or end < start or end > len(raw)):
        fail("E_DIAG_SPAN", f"{what}: span out of bounds")
    piece = raw[start:end]
    if b"\n" in piece or b"\r" in piece:
        fail("E_DIAG_SPAN", f"{what}: v1 labels must be single-line")
    return {"start": start, "end": end}


def find_needle(raw, needle, what):
    if not isinstance(needle, str) or not needle:
        fail("E_DIAG_NEEDLE", f"{what}: needle must be a non-empty string")
    encoded = needle.encode("utf-8")
    if b"\n" in encoded or b"\r" in encoded:
        fail("E_DIAG_NEEDLE", f"{what}: needle must be single-line")
    pos = raw.find(encoded)
    if pos < 0:
        fail("E_DIAG_NEEDLE", f"{what}: needle {needle!r} not found in file")
    return {"start": pos, "end": pos + len(encoded)}


def main():
    try:
        data = json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_DIAG_STRUCTURE", f"invalid input JSON: {exc}")
    check_keys(data, ["files", "findings"], "input")
    files = data["files"]
    findings = data["findings"]
    if not isinstance(files, list) or not files:
        fail("E_DIAG_STRUCTURE", "files must be a non-empty list")
    if not isinstance(findings, list) or not findings:
        fail("E_DIAG_STRUCTURE", "findings must be a non-empty list")
    by_path = {}
    files_out = []
    for idx, file in enumerate(files):
        check_keys(file, ["path", "text"], f"file {idx}")
        path, text = file["path"], file["text"]
        if not isinstance(path, str) or not path or not isinstance(text, str):
            fail("E_DIAG_STRUCTURE", f"file {idx}: path/text required")
        if path in by_path:
            fail("E_DIAG_STRUCTURE", f"duplicate file path {path}")
        raw = text.encode("utf-8")
        by_path[path] = raw
        files_out.append({"path": path, "text": text})
    files_out.sort(key=lambda f: f["path"])

    diagnostics = []
    for idx, finding in enumerate(findings):
        what = f"findings[{idx}]"
        if not isinstance(finding, dict):
            fail("E_DIAG_STRUCTURE", f"{what} must be an object")
        allowed = {"code", "severity", "message", "file", "primary", "secondary", "suggestion"}
        if not {"code", "severity", "message", "file", "primary"} <= set(finding.keys()) or set(finding.keys()) - allowed:
            fail("E_DIAG_STRUCTURE", f"{what}: missing or extra keys")
        code, severity, message, path = finding["code"], finding["severity"], finding["message"], finding["file"]
        if not isinstance(code, str) or not CODE.match(code):
            fail("E_DIAG_CODE", f"{what}: code must match E####")
        if severity not in SEVERITIES:
            fail("E_DIAG_STRUCTURE", f"{what}: unknown severity {severity!r}")
        if not isinstance(message, str) or not message:
            fail("E_DIAG_STRUCTURE", f"{what}: message required")
        if path not in by_path:
            fail("E_DIAG_FILE", f"{what}: unknown file {path!r}")
        raw = by_path[path]
        primary = finding["primary"]
        check_keys(primary, ["label", "needle"], f"{what}.primary")
        if not isinstance(primary["label"], str) or not primary["label"]:
            fail("E_DIAG_STRUCTURE", f"{what}.primary: label message required")
        primary_span = find_needle(raw, primary["needle"], f"{what}.primary")
        labels = [{"style": "primary", "span": primary_span, "message": primary["label"]}]
        secondaries = finding.get("secondary", [])
        if not isinstance(secondaries, list):
            fail("E_DIAG_STRUCTURE", f"{what}.secondary must be a list")
        secondary_out = []
        for sidx, secondary in enumerate(secondaries):
            check_keys(secondary, ["label", "needle"], f"{what}.secondary[{sidx}]")
            if not isinstance(secondary["label"], str) or not secondary["label"]:
                fail("E_DIAG_STRUCTURE", f"{what}.secondary[{sidx}]: label message required")
            span = find_needle(raw, secondary["needle"], f"{what}.secondary[{sidx}]")
            secondary_out.append({"style": "secondary", "span": span, "message": secondary["label"]})
        secondary_out.sort(key=lambda l: (l["span"]["start"], l["span"]["end"], l["message"]))
        labels.extend(secondary_out)
        diag = {"code": code, "severity": severity, "message": message, "file": path, "labels": labels}
        if "suggestion" in finding:
            suggestion = finding["suggestion"]
            check_keys(suggestion, ["applicability", "message", "needle", "replacement"], f"{what}.suggestion")
            if suggestion["applicability"] not in APPLICABILITY:
                fail("E_DIAG_APPLICABILITY", f"{what}: unknown suggestion applicability")
            if not isinstance(suggestion["message"], str) or not suggestion["message"]:
                fail("E_DIAG_STRUCTURE", f"{what}: suggestion message required")
            if not isinstance(suggestion["replacement"], str):
                fail("E_DIAG_STRUCTURE", f"{what}: suggestion replacement must be a string")
            span = find_needle(raw, suggestion["needle"], f"{what}.suggestion")
            diag["suggestion"] = {
                "message": suggestion["message"],
                "span": span,
                "replacement": suggestion["replacement"],
                "applicability": suggestion["applicability"],
            }
        diagnostics.append(diag)
    diagnostics.sort(key=lambda d: (d["file"], d["labels"][0]["span"]["start"], d["labels"][0]["span"]["end"], d["code"]))
    for i in range(len(diagnostics) - 1):
        a, b = diagnostics[i], diagnostics[i + 1]
        if (a["file"], a["labels"][0]["span"]["start"], a["labels"][0]["span"]["end"], a["code"]) == (
            b["file"], b["labels"][0]["span"]["start"], b["labels"][0]["span"]["end"], b["code"]
        ):
            fail("E_DIAG_STRUCTURE", "duplicate diagnostics are not canonical in v1")
    payload = {"files": files_out, "diagnostics": diagnostics}
    envelope = {"contract": "slime.diagnostics", "encoding": "json", "version": 1, "payload": payload}
    sys.stdout.buffer.write(canon(envelope))


if __name__ == "__main__":
    main()
