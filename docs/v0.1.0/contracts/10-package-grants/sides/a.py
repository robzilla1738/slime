#!/usr/bin/env python3
"""Side A for contract 10: normalizes a manifest graph and emits canonical wire."""
import json
import re
import sys

CATALOG = {"Fs", "Net", "Db", "Clock", "Env", "Input", "Gpu", "Random", "Stdio"}
SEMVER = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+$")
SIMPLE = {"Clock", "Input", "Gpu", "Random", "Stdio"}


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def check_keys(obj, keys, code, what):
    if not isinstance(obj, dict) or sorted(obj.keys()) != sorted(keys):
        fail(code, f"{what} must have keys {', '.join(sorted(keys))}")


def check_caps(caps, what):
    if not isinstance(caps, list) or any(not isinstance(c, str) for c in caps):
        fail("E_PACKAGE_STRUCTURE", f"{what}: capabilities must be strings")
    for cap in caps:
        if cap not in CATALOG:
            fail("E_PACKAGE_CAPABILITY_UNKNOWN", f"{what}: unknown capability {cap!r}")
    return sorted(set(caps))


def check_source(raw, what):
    check_keys(raw, ["kind", "value"], "E_PACKAGE_STRUCTURE", what)
    if raw["kind"] not in ("path", "vendor", "git", "registry"):
        fail("E_PACKAGE_STRUCTURE", f"{what}: unknown source kind")
    if not isinstance(raw["value"], str) or not raw["value"]:
        fail("E_PACKAGE_STRUCTURE", f"{what}: source value required")
    return {"kind": raw["kind"], "value": raw["value"]}


def check_grant(raw, what):
    if not isinstance(raw, dict) or raw.get("capability") not in CATALOG:
        fail("E_PACKAGE_GRANT", f"{what}: grant needs a catalog capability")
    cap = raw["capability"]
    if cap == "Fs":
        check_keys(raw, ["capability", "root", "readonly"], "E_PACKAGE_GRANT", what)
        if not isinstance(raw["root"], str) or not raw["root"] or not isinstance(raw["readonly"], bool):
            fail("E_PACKAGE_GRANT", f"{what}: Fs grant needs non-empty root and readonly bool")
        return dict(raw)
    if cap == "Net":
        check_keys(raw, ["capability", "host", "mode", "port"], "E_PACKAGE_GRANT", what)
        if (not isinstance(raw["host"], str) or not raw["host"] or raw["mode"] not in ("connect", "listen")
                or not isinstance(raw["port"], int) or isinstance(raw["port"], bool) or not (1 <= raw["port"] <= 65535)):
            fail("E_PACKAGE_GRANT", f"{what}: Net grant malformed")
        return dict(raw)
    if cap == "Db":
        check_keys(raw, ["capability", "path"], "E_PACKAGE_GRANT", what)
        if not isinstance(raw["path"], str) or not raw["path"]:
            fail("E_PACKAGE_GRANT", f"{what}: Db grant needs a path")
        return dict(raw)
    if cap == "Env":
        check_keys(raw, ["capability", "names"], "E_PACKAGE_GRANT", what)
        names = raw["names"]
        if not isinstance(names, list) or any(not isinstance(n, str) or not n for n in names) or names != sorted(set(names)):
            fail("E_PACKAGE_GRANT", f"{what}: Env grant names must be sorted unique strings")
        return {"capability": "Env", "names": list(names)}
    check_keys(raw, ["capability"], "E_PACKAGE_GRANT", what)
    return {"capability": cap}


def main():
    try:
        data = json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_PACKAGE_STRUCTURE", f"invalid input JSON: {exc}")
    check_keys(data, ["packages", "root"], "E_PACKAGE_STRUCTURE", "input")
    root = data["root"]
    if not isinstance(root, str) or not root:
        fail("E_PACKAGE_STRUCTURE", "root required")
    packages_raw = data["packages"]
    if not isinstance(packages_raw, dict) or not packages_raw:
        fail("E_PACKAGE_STRUCTURE", "packages must be a non-empty object")

    packages = []
    edges = []
    for name, raw in packages_raw.items():
        if not isinstance(name, str) or not name or not isinstance(raw, dict):
            fail("E_PACKAGE_STRUCTURE", f"package {name!r} malformed")
        check_keys(raw, ["dependencies", "edition", "requires", "trusted", "version"], "E_PACKAGE_STRUCTURE", f"package {name}")
        if not isinstance(raw["version"], str) or not SEMVER.match(raw["version"]):
            fail("E_PACKAGE_STRUCTURE", f"package {name}: version must be x.y.z")
        if raw["edition"] not in ("0.4", "0.5"):
            fail("E_PACKAGE_STRUCTURE", f"package {name}: edition must be 0.4 or 0.5")
        if not isinstance(raw["trusted"], bool):
            fail("E_PACKAGE_STRUCTURE", f"package {name}: trusted must be bool")
        requires = check_caps(raw["requires"], f"package {name}")
        packages.append({
            "name": name,
            "version": raw["version"],
            "edition": raw["edition"],
            "trusted": raw["trusted"],
            "requires": requires,
        })
        deps = raw["dependencies"]
        if not isinstance(deps, dict):
            fail("E_PACKAGE_STRUCTURE", f"package {name}: dependencies must be an object")
        for alias, dep in deps.items():
            if not isinstance(alias, str) or not alias or not isinstance(dep, dict):
                fail("E_PACKAGE_STRUCTURE", f"package {name}: dependency {alias!r} malformed")
            check_keys(dep, ["allow_trusted", "capabilities", "grants", "source"], "E_PACKAGE_STRUCTURE",
                       f"package {name} dependency {alias}")
            if not isinstance(dep["allow_trusted"], bool):
                fail("E_PACKAGE_STRUCTURE", f"package {name} dependency {alias}: allow_trusted must be bool")
            caps = check_caps(dep["capabilities"], f"package {name} dependency {alias}")
            raw_grants = dep["grants"]
            if not isinstance(raw_grants, list):
                fail("E_PACKAGE_STRUCTURE", f"package {name} dependency {alias}: grants must be a list")
            grant_by_key = {}
            for gidx, grant in enumerate(raw_grants):
                checked = check_grant(grant, f"{name}->{alias} grant {gidx}")
                grant_by_key[canon(checked)] = checked
            grants = [grant_by_key[k] for k in sorted(grant_by_key.keys())]
            edges.append({
                "parent": name,
                "alias": alias,
                "child": alias,
                "source": check_source(dep["source"], f"package {name} dependency {alias} source"),
                "capabilities": caps,
                "grants": grants,
                "allow_trusted": dep["allow_trusted"],
            })
    packages.sort(key=lambda p: p["name"])
    edges.sort(key=lambda e: (e["parent"], e["alias"]))
    payload = {"root": root, "packages": packages, "edges": edges}
    envelope = {"contract": "slime.package", "encoding": "json", "version": 1, "payload": payload}
    sys.stdout.buffer.write(canon(envelope))


if __name__ == "__main__":
    main()
