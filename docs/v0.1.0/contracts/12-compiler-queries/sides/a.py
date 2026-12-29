#!/usr/bin/env python3
"""Side A for contract 12: incremental query engine stub emitting canonical query logs."""
import hashlib
import json
import re
import sys

CODE = re.compile(r"^E[0-9]{4}$")
SEVERITIES = {"error", "warning", "note", "help"}
KINDS = {"definition_fingerprints", "diagnostics", "affected", "hover"}


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def check_keys(obj, keys, what):
    if not isinstance(obj, dict) or sorted(obj.keys()) != sorted(keys):
        fail("E_QUERY_STRUCTURE", f"{what} must have keys {', '.join(sorted(keys))}")


def sha(text):
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def is_int(v):
    return isinstance(v, int) and not isinstance(v, bool)


def main():
    try:
        data = json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_QUERY_STRUCTURE", f"invalid input JSON: {exc}")
    check_keys(data, ["queries", "revisions"], "input")
    raw_revisions = data["revisions"]
    raw_queries = data["queries"]
    if not isinstance(raw_revisions, list) or not raw_revisions:
        fail("E_QUERY_STRUCTURE", "revisions required")
    if not isinstance(raw_queries, list) or not raw_queries:
        fail("E_QUERY_STRUCTURE", "queries required")

    revisions = {}
    revision_order = []
    previous_rev = 0
    for ridx, raw in enumerate(raw_revisions):
        check_keys(raw, ["definitions", "diagnostics", "revision", "tests"], f"revisions[{ridx}]")
        rev = raw["revision"]
        if not is_int(rev) or rev < 1 or rev <= previous_rev:
            fail("E_QUERY_STRUCTURE", "revisions must be strictly increasing positive integers")
        previous_rev = rev
        definitions = []
        def_ids = set()
        if not isinstance(raw["definitions"], list):
            fail("E_QUERY_STRUCTURE", f"revision {rev}: definitions must be a list")
        for didx, d in enumerate(raw["definitions"]):
            check_keys(d, ["body", "id", "signature"], f"revision {rev} definition {didx}")
            if not isinstance(d["id"], str) or not d["id"] or d["id"] in def_ids:
                fail("E_QUERY_STRUCTURE", f"revision {rev}: definition ids must be unique strings")
            if not isinstance(d["signature"], str) or not d["signature"] or not isinstance(d["body"], str):
                fail("E_QUERY_STRUCTURE", f"revision {rev}: definition {d['id']} signature/body malformed")
            def_ids.add(d["id"])
            definitions.append({"id": d["id"], "signature": d["signature"], "body": d["body"]})
        definitions.sort(key=lambda x: x["id"])
        tests = []
        test_names = set()
        if not isinstance(raw["tests"], list):
            fail("E_QUERY_STRUCTURE", f"revision {rev}: tests must be a list")
        for tidx, t in enumerate(raw["tests"]):
            check_keys(t, ["name", "uses"], f"revision {rev} test {tidx}")
            if not isinstance(t["name"], str) or not t["name"] or t["name"] in test_names:
                fail("E_QUERY_STRUCTURE", f"revision {rev}: test names must be unique strings")
            if not isinstance(t["uses"], list) or any(not isinstance(u, str) or u not in def_ids for u in t["uses"]):
                fail("E_QUERY_UNKNOWN_DEF", f"revision {rev}: test {t['name']} uses an unknown definition")
            test_names.add(t["name"])
            tests.append({"name": t["name"], "uses": sorted(set(t["uses"]))})
        tests.sort(key=lambda x: x["name"])
        diagnostics = []
        if not isinstance(raw["diagnostics"], list):
            fail("E_QUERY_STRUCTURE", f"revision {rev}: diagnostics must be a list")
        for didx, diag in enumerate(raw["diagnostics"]):
            check_keys(diag, ["code", "def_id", "message", "severity"], f"revision {rev} diagnostic {didx}")
            if not isinstance(diag["code"], str) or not CODE.match(diag["code"]):
                fail("E_QUERY_STRUCTURE", f"revision {rev}: diagnostic code malformed")
            if diag["severity"] not in SEVERITIES:
                fail("E_QUERY_STRUCTURE", f"revision {rev}: diagnostic severity malformed")
            if not isinstance(diag["message"], str) or not diag["message"]:
                fail("E_QUERY_STRUCTURE", f"revision {rev}: diagnostic message required")
            if diag["def_id"] not in def_ids:
                fail("E_QUERY_UNKNOWN_DEF", f"revision {rev}: diagnostic references unknown definition")
            diagnostics.append({
                "code": diag["code"], "severity": diag["severity"],
                "message": diag["message"], "def_id": diag["def_id"],
            })
        diagnostics.sort(key=lambda d: (d["code"], d["def_id"], d["message"], d["severity"]))
        revisions[rev] = {
            "revision": rev,
            "definitions": definitions,
            "tests": tests,
            "diagnostics": diagnostics,
        }
        revision_order.append(rev)

    def fingerprints(rev):
        return [
            {"id": d["id"], "signature_hash": sha(d["signature"]), "body_hash": sha(d["body"])}
            for d in revisions[rev]["definitions"]
        ]

    invalidation_cache = {}

    def invalidation(rev):
        if rev in invalidation_cache:
            return invalidation_cache[rev]
        current = {d["id"]: d for d in revisions[rev]["definitions"]}
        prev_rev = rev - 1
        previous = {d["id"]: d for d in revisions[prev_rev]["definitions"]} if prev_rev in revisions else {}
        changed_sigs = []
        changed_bodies = []
        for did in sorted(current):
            d = current[did]
            p = previous.get(did)
            if p is None or sha(p["signature"]) != sha(d["signature"]):
                changed_sigs.append(did)
            if p is None or sha(p["body"]) != sha(d["body"]):
                changed_bodies.append(did)
        rechecked = sorted(set(changed_sigs) | set(changed_bodies))
        result = (changed_sigs, changed_bodies, rechecked)
        invalidation_cache[rev] = result
        return result

    def affected_tests(rev, rechecked):
        names = [
            t["name"] for t in revisions[rev]["tests"]
            if any(u in rechecked for u in t["uses"])
        ]
        return sorted(names)

    normalized_queries = []
    responses = []
    seen_keys = set()
    for idx, raw in enumerate(raw_queries):
        seq = idx + 1
        if not isinstance(raw, dict) or raw.get("seq") != seq:
            fail("E_QUERY_STRUCTURE", f"queries[{idx}]: seq must equal {seq}")
        kind = raw.get("kind")
        if kind not in KINDS:
            fail("E_QUERY_STRUCTURE", f"queries[{idx}]: unknown kind {kind!r}")
        rev = raw.get("revision")
        if not is_int(rev) or rev not in revisions:
            fail("E_QUERY_STRUCTURE", f"queries[{idx}]: unknown revision")
        if kind == "hover":
            check_keys(raw, ["def_id", "kind", "revision", "seq"], f"queries[{idx}]")
            if not isinstance(raw["def_id"], str) or not raw["def_id"]:
                fail("E_QUERY_STRUCTURE", f"queries[{idx}]: hover needs def_id")
        else:
            check_keys(raw, ["kind", "revision", "seq"], f"queries[{idx}]")
        query = {"seq": seq, "revision": rev, "kind": kind}
        if kind == "hover":
            query["def_id"] = raw["def_id"]
        normalized_queries.append(query)

        changed_sigs, changed_bodies, rechecked = invalidation(rev)
        key = (rev, kind, raw.get("def_id", ""))
        cache_hit = key in seen_keys
        seen_keys.add(key)
        if kind == "definition_fingerprints":
            result = fingerprints(rev)
        elif kind == "diagnostics":
            result = revisions[rev]["diagnostics"]
        elif kind == "affected":
            result = {"affected_tests": affected_tests(rev, rechecked)}
        else:
            defs = {d["id"]: d for d in revisions[rev]["definitions"]}
            if raw["def_id"] not in defs:
                fail("E_QUERY_UNKNOWN_DEF", f"hover on unknown definition {raw['def_id']!r}")
            d = defs[raw["def_id"]]
            result = {
                "id": d["id"],
                "signature": d["signature"],
                "signature_hash": sha(d["signature"]),
                "body_hash": sha(d["body"]),
            }
        responses.append({
            "seq": seq,
            "revision": rev,
            "kind": kind,
            "cache_hit": cache_hit,
            "changed_sigs": changed_sigs,
            "changed_bodies": changed_bodies,
            "rechecked_defs": rechecked,
            "result": result,
        })

    payload = {
        "revisions": [revisions[r] for r in revision_order],
        "queries": normalized_queries,
        "responses": responses,
    }
    envelope = {"contract": "slime.queries", "encoding": "json", "version": 1, "payload": payload}
    sys.stdout.buffer.write(canon(envelope))


if __name__ == "__main__":
    main()
