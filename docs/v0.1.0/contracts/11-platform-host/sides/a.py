#!/usr/bin/env python3
"""Side A for contract 11: host client request generator and response verifier."""
import json
import sys

OPS = {
    "clock.monotonic_ns", "fs.open", "fs.read", "fs.write", "fs.close",
    "net.tcp_connect", "process.env", "desktop.clipboard.read", "desktop.clipboard.write",
}
ERROR_CODES = {"permission_denied", "path_escape", "not_found", "invalid_argument", "limit_exceeded", "io_error", "unsupported"}
ALLOWED_ERRORS = {"not_found", "invalid_argument", "limit_exceeded", "io_error", "unsupported"}


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def check_keys(obj, keys, code, what):
    if not isinstance(obj, dict) or sorted(obj.keys()) != sorted(keys):
        fail(code, f"{what} must have keys {', '.join(sorted(keys))}")


def is_int(v):
    return isinstance(v, int) and not isinstance(v, bool)


def path_is_escape(path):
    if path.startswith("/") or path.startswith("\\") or "\\" in path:
        return True
    return any(part == ".." for part in path.split("/"))


def parse_grants(raw, code):
    check_keys(raw, ["clock", "desktop", "env", "fs", "net"], code, "grants")
    if not isinstance(raw["clock"], bool):
        fail(code, "grants.clock must be bool")
    check_keys(raw["desktop"], ["clipboard"], code, "grants.desktop")
    if not isinstance(raw["desktop"]["clipboard"], bool):
        fail(code, "grants.desktop.clipboard must be bool")
    check_keys(raw["env"], ["names"], code, "grants.env")
    names = raw["env"]["names"]
    if not isinstance(names, list) or any(not isinstance(n, str) or not n for n in names):
        fail(code, "grants.env.names must be non-empty strings")
    if len(set(names)) != len(names):
        fail(code, "duplicate env name")
    check_keys(raw["fs"], ["open_limit", "roots"], code, "grants.fs")
    if not is_int(raw["fs"]["open_limit"]) or raw["fs"]["open_limit"] < 1:
        fail(code, "grants.fs.open_limit must be >= 1")
    roots = raw["fs"]["roots"]
    if not isinstance(roots, list):
        fail(code, "grants.fs.roots must be a list")
    out_roots = []
    for root in roots:
        check_keys(root, ["path", "readonly"], code, "fs root")
        if not isinstance(root["path"], str) or not root["path"] or path_is_escape(root["path"]):
            fail(code, "fs root path must be a safe relative path")
        if not isinstance(root["readonly"], bool):
            fail(code, "fs root readonly must be bool")
        out_roots.append({"path": root["path"], "readonly": root["readonly"]})
    check_keys(raw["net"], ["rules"], code, "grants.net")
    rules = raw["net"]["rules"]
    if not isinstance(rules, list):
        fail(code, "grants.net.rules must be a list")
    out_rules = []
    for rule in rules:
        check_keys(rule, ["host", "mode", "port"], code, "net rule")
        if not isinstance(rule["host"], str) or not rule["host"]:
            fail(code, "net rule host required")
        if rule["mode"] not in ("connect", "listen"):
            fail(code, "net rule mode must be connect or listen")
        if not is_int(rule["port"]) or not (1 <= rule["port"] <= 65535):
            fail(code, "net rule port out of range")
        out_rules.append({"host": rule["host"], "port": rule["port"], "mode": rule["mode"]})
    root_keys = [canon(r) for r in out_roots]
    if len(set(root_keys)) != len(root_keys):
        fail(code, "duplicate fs root")
    rule_keys = [canon(r) for r in out_rules]
    if len(set(rule_keys)) != len(rule_keys):
        fail(code, "duplicate net rule")
    return {
        "clock": raw["clock"],
        "desktop": {"clipboard": raw["desktop"]["clipboard"]},
        "env": {"names": sorted(set(names))},
        "fs": {
            "roots": [out_roots[i] for i in sorted(range(len(out_roots)), key=lambda i: out_roots[i]["path"])],
            "open_limit": raw["fs"]["open_limit"],
        },
        "net": {
            "rules": [out_rules[i] for i in sorted(range(len(out_rules)), key=lambda i: (out_rules[i]["host"], out_rules[i]["port"], out_rules[i]["mode"]))]
        },
    }


def check_args(op, args, code):
    if op == "clock.monotonic_ns":
        check_keys(args, [], code, "args")
    elif op == "fs.open":
        check_keys(args, ["mode", "path"], code, "args")
        if not isinstance(args["path"], str) or not args["path"] or args["mode"] not in ("read", "write"):
            fail(code, "fs.open args malformed")
    elif op == "fs.read":
        check_keys(args, ["handle", "max_bytes"], code, "args")
        if not is_int(args["handle"]) or args["handle"] < 1 or not is_int(args["max_bytes"]) or args["max_bytes"] < 0:
            fail(code, "fs.read args malformed")
    elif op == "fs.write":
        check_keys(args, ["handle", "text"], code, "args")
        if not is_int(args["handle"]) or args["handle"] < 1 or not isinstance(args["text"], str):
            fail(code, "fs.write args malformed")
    elif op == "fs.close":
        check_keys(args, ["handle"], code, "args")
        if not is_int(args["handle"]) or args["handle"] < 1:
            fail(code, "fs.close args malformed")
    elif op == "net.tcp_connect":
        check_keys(args, ["host", "port"], code, "args")
        if not isinstance(args["host"], str) or not args["host"] or not is_int(args["port"]) or not (1 <= args["port"] <= 65535):
            fail(code, "net.tcp_connect args malformed")
    elif op == "process.env":
        check_keys(args, ["name"], code, "args")
        if not isinstance(args["name"], str) or not args["name"]:
            fail(code, "process.env args malformed")
    elif op == "desktop.clipboard.read":
        check_keys(args, ["max_bytes"], code, "args")
        if not is_int(args["max_bytes"]) or args["max_bytes"] < 0:
            fail(code, "desktop.clipboard.read args malformed")
    elif op == "desktop.clipboard.write":
        check_keys(args, ["text"], code, "args")
        if not isinstance(args["text"], str):
            fail(code, "desktop.clipboard.write args malformed")


def parse_json(data, code):
    try:
        return json.loads(data.decode("utf-8"), parse_constant=lambda n: (_ for _ in ()).throw(ValueError(n)))
    except Exception as exc:
        fail(code, f"invalid JSON: {exc}")


def check_envelope(obj, code):
    if not isinstance(obj, dict) or sorted(obj.keys()) != ["contract", "encoding", "payload", "version"]:
        fail(code, "bad envelope keys")
    if obj["contract"] != "slime.host":
        fail("E_CONTRACT_ID", "wrong contract")
    if obj["version"] != 1:
        fail("E_CONTRACT_VERSION", "wrong version")
    if obj["encoding"] != "json":
        fail("E_CONTRACT_ENCODING", "wrong encoding")


def mode_request():
    data = parse_json(sys.stdin.buffer.read(), "E_HOST_INPUT")
    check_keys(data, ["calls", "session"], "E_HOST_INPUT", "input")
    session = data["session"]
    check_keys(session, ["grants", "id"], "E_HOST_INPUT", "session")
    if not isinstance(session["id"], str) or not session["id"]:
        fail("E_HOST_INPUT", "session.id required")
    grants = parse_grants(session["grants"], "E_HOST_INPUT")
    calls = data["calls"]
    if not isinstance(calls, list) or not calls:
        fail("E_HOST_INPUT", "calls required")
    requests = []
    previous_id = 0
    for idx, call in enumerate(calls):
        check_keys(call, ["args", "id", "op"], "E_HOST_INPUT", f"calls[{idx}]")
        rid, op, args = call["id"], call["op"], call["args"]
        if not is_int(rid) or rid <= previous_id:
            fail("E_HOST_INPUT", "call ids must be strictly increasing positive integers")
        previous_id = rid
        if op not in OPS:
            fail("E_HOST_INPUT", f"unknown op {op!r}")
        check_args(op, args, "E_HOST_INPUT")
        requests.append({"request_id": rid, "op": op, "args": args})
    payload = {"session": {"id": session["id"], "grants": grants}, "requests": requests}
    env = {"contract": "slime.host", "encoding": "json", "version": 1, "payload": payload}
    sys.stdout.buffer.write(canon(env))


def expected_denial(grants, op, args):
    if path_is_escape(args.get("path", "")) and op == "fs.open":
        return "path_escape"
    if op == "clock.monotonic_ns":
        return None if grants["clock"] else "permission_denied"
    if op == "fs.open":
        path = args["path"]
        matches = [r for r in grants["fs"]["roots"] if path == r["path"] or path.startswith(r["path"] + "/")]
        if not matches:
            return "permission_denied"
        root = max(matches, key=lambda r: len(r["path"]))
        if args["mode"] == "write" and root["readonly"]:
            return "permission_denied"
        return None
    if op in ("fs.read", "fs.write", "fs.close"):
        return None if grants["fs"]["roots"] else "permission_denied"
    if op == "net.tcp_connect":
        for rule in grants["net"]["rules"]:
            if rule["mode"] == "connect" and rule["host"] == args["host"] and rule["port"] == args["port"]:
                return None
        return "permission_denied"
    if op == "process.env":
        return None if args["name"] in grants["env"]["names"] else "permission_denied"
    if op in ("desktop.clipboard.read", "desktop.clipboard.write"):
        return None if grants["desktop"]["clipboard"] else "permission_denied"
    return "permission_denied"


def check_value(op, value):
    if op == "clock.monotonic_ns":
        check_keys(value, ["value"], "E_HOST_RESPONSE_MISMATCH", "clock value")
        if not is_int(value["value"]) or value["value"] < 0:
            fail("E_HOST_RESPONSE_MISMATCH", "clock value must be a non-negative integer")
    elif op == "fs.open":
        check_keys(value, ["handle"], "E_HOST_RESPONSE_MISMATCH", "fs.open value")
        if not is_int(value["handle"]) or value["handle"] < 1:
            fail("E_HOST_RESPONSE_MISMATCH", "handle must be positive")
    elif op == "fs.read":
        check_keys(value, ["eof", "text"], "E_HOST_RESPONSE_MISMATCH", "fs.read value")
        if not isinstance(value["eof"], bool) or not isinstance(value["text"], str):
            fail("E_HOST_RESPONSE_MISMATCH", "fs.read value malformed")
    elif op in ("fs.write", "fs.close", "desktop.clipboard.write"):
        check_keys(value, [], "E_HOST_RESPONSE_MISMATCH", f"{op} value")
    elif op == "net.tcp_connect":
        check_keys(value, ["connected", "peer"], "E_HOST_RESPONSE_MISMATCH", "net value")
        if value["connected"] is not True or not isinstance(value["peer"], str) or not value["peer"]:
            fail("E_HOST_RESPONSE_MISMATCH", "net value malformed")
    elif op == "process.env":
        check_keys(value, ["value"], "E_HOST_RESPONSE_MISMATCH", "env value")
        if not isinstance(value["value"], str):
            fail("E_HOST_RESPONSE_MISMATCH", "env value must be string")
    elif op == "desktop.clipboard.read":
        check_keys(value, ["text"], "E_HOST_RESPONSE_MISMATCH", "clipboard value")
        if not isinstance(value["text"], str):
            fail("E_HOST_RESPONSE_MISMATCH", "clipboard value must be string")
    else:
        fail("E_HOST_RESPONSE_MISMATCH", f"unsupported op {op}")


def mode_verify():
    data = parse_json(sys.stdin.buffer.read(), "E_HOST_RESPONSE_MISMATCH")
    check_keys(data, ["requests", "responses"], "E_HOST_RESPONSE_MISMATCH", "verify input")
    req_env, resp_env = data["requests"], data["responses"]
    check_envelope(req_env, "E_HOST_RESPONSE_MISMATCH")
    check_envelope(resp_env, "E_HOST_RESPONSE_MISMATCH")
    check_keys(req_env["payload"], ["requests", "session"], "E_HOST_RESPONSE_MISMATCH", "requests payload")
    check_keys(resp_env["payload"], ["responses"], "E_HOST_RESPONSE_MISMATCH", "responses payload")
    session = req_env["payload"]["session"]
    check_keys(session, ["grants", "id"], "E_HOST_RESPONSE_MISMATCH", "session")
    grants = parse_grants(session["grants"], "E_HOST_RESPONSE_MISMATCH")
    requests = req_env["payload"]["requests"]
    responses = resp_env["payload"]["responses"]
    if not isinstance(requests, list) or not isinstance(responses, list):
        fail("E_HOST_RESPONSE_MISMATCH", "requests/responses must be lists")
    if len(requests) != len(responses):
        fail("E_HOST_RESPONSE_MISMATCH", f"response count {len(responses)} != request count {len(requests)}")
    outcomes = []
    for idx, (req, resp) in enumerate(zip(requests, responses)):
        check_keys(req, ["args", "op", "request_id"], "E_HOST_RESPONSE_MISMATCH", f"requests[{idx}]")
        op, rid = req["op"], req["request_id"]
        if op not in OPS:
            fail("E_HOST_RESPONSE_MISMATCH", f"unknown request op {op}")
        check_args(op, req["args"], "E_HOST_RESPONSE_MISMATCH")
        if not isinstance(resp, dict):
            fail("E_HOST_RESPONSE_MISMATCH", f"responses[{idx}] must be an object")
        if resp.get("request_id") != rid:
            fail("E_HOST_RESPONSE_MISMATCH", f"responses[{idx}].request_id does not match request")
        if "ok" not in resp or not isinstance(resp["ok"], bool):
            fail("E_HOST_RESPONSE_MISMATCH", f"responses[{idx}] missing bool ok")
        denial = expected_denial(grants, op, req["args"])
        if resp["ok"]:
            check_keys(resp, ["ok", "request_id", "value"], "E_HOST_RESPONSE_MISMATCH", f"responses[{idx}]")
            if denial is not None:
                fail("E_HOST_DENIED_ACCEPTED", f"request {rid} ({op}) should fail with {denial}")
            check_value(op, resp["value"])
            outcomes.append({"request_id": rid, "status": "ok", "op": op, "value": resp["value"]})
        else:
            check_keys(resp, ["error", "ok", "request_id"], "E_HOST_RESPONSE_MISMATCH", f"responses[{idx}]")
            error = resp["error"]
            check_keys(error, ["code", "message"], "E_HOST_RESPONSE_MISMATCH", f"responses[{idx}].error")
            if error["code"] not in ERROR_CODES or not isinstance(error["message"], str):
                fail("E_HOST_RESPONSE_MISMATCH", f"responses[{idx}]: malformed error")
            if denial is not None:
                if error["code"] != denial:
                    fail("E_HOST_RESPONSE_MISMATCH", f"request {rid} denied with {error['code']}, expected {denial}")
            elif error["code"] not in ALLOWED_ERRORS:
                fail("E_HOST_RESPONSE_MISMATCH", f"request {rid} was allowed but denied with {error['code']}")
            outcomes.append({"request_id": rid, "status": "error", "op": op, "code": error["code"]})
    sys.stdout.buffer.write(canon({"verified": True, "outcomes": outcomes}))


def main():
    args = sys.argv[1:]
    if args == ["--mode", "request"]:
        mode_request()
    elif args == ["--mode", "verify"]:
        mode_verify()
    else:
        fail("E_HOST_INPUT", "side A requires --mode request or --mode verify")


if __name__ == "__main__":
    main()
