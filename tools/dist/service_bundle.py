#!/usr/bin/env python3
"""Build, verify, activate, and roll back reproducible Slime service bundles (Y05).

Supports three explicit host modes sharing the `slime.host.v1` contract:
  - native:         executable + validated config schema + systemd/supervisor spec
  - container:      minimal OCI Containerfile (FROM scratch, non-root, read-only) + oci-config.json
  - request-driven: explicit provider contract JSON + zero-dep Node request-driven adapter

Every bundle is sorted, timestamp-normalized (`SOURCE_DATE_EPOCH=0`), host-path-free,
checksummed (`SHA256SUMS`), and round-trip verified as a deterministic `.tar.gz`.
"""

import argparse
import gzip
import hashlib
import json
import os
import pathlib
import re
import shutil
import sys
import tarfile

SCHEMA_VERSION = 1
PROVIDER_INTERFACE = "slime.host.v1"
HOST_MODES = ("native", "container", "request-driven")
SERVICE_NAME_RE = re.compile(r"^[a-z0-9][a-z0-9_-]{0,63}$")
VERSION_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$")
HOST_PATH_LEAKS_BYTES = (b"/Users/", b"/home/", b"C:\\Users\\", b"/private/var/")
SECRET_PATTERNS_BYTES = (
    re.compile(rb"sk_(?:live|test)_[A-Za-z0-9_-]{8,}"),
    re.compile(rb"gh[pousr]_[A-Za-z0-9_-]{16,}"),
    re.compile(rb"xox[bpar]-[A-Za-z0-9_-]{10,}"),
    re.compile(rb"AKIA[0-9A-Z]{16}"),
    re.compile(rb"Bearer\s+[A-Za-z0-9._~+/=-]{8,}"),
    re.compile(rb"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    re.compile(rb"\b\d{3}-\d{2}-\d{4}\b"),
    re.compile(rb"\b(?:\d{4}[- ]){3}\d{4}\b"),
    re.compile(rb"\b\d{13,19}\b"),
)
DEFAULT_ENDPOINTS = {
    "health": "/health",
    "readiness": "/ready",
    "metrics": "/metrics",
}
DEFAULT_SIGNALS = {
    "reload": "SIGHUP",
    "drain": "SIGTERM",
    "interrupt": "SIGINT",
    "drain_timeout_ms": 2000,
    "timeout_exit_code": 124,
}


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: pathlib.Path) -> str:
    return sha256_bytes(path.read_bytes())


def canonical_json(obj: object) -> bytes:
    return (json.dumps(obj, indent=2, sort_keys=True) + "\n").encode("utf-8")


def write_normalized(path: pathlib.Path, content: bytes, mode: int = 0o644) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
    os.chmod(path, mode)


def validate_service_name(name: str) -> str:
    if not SERVICE_NAME_RE.fullmatch(name):
        raise ValueError(f"invalid service name {name!r} (expected lowercase [a-z0-9_-], max 64 chars)")
    return name


def validate_version(ver: str) -> str:
    if not VERSION_RE.fullmatch(ver) or ".." in ver:
        raise ValueError(f"invalid version {ver!r} (expected [A-Za-z0-9._+-], no '..', max 64 chars)")
    return ver


def validate_port(port: int) -> int:
    if isinstance(port, bool) or not isinstance(port, int) or port < 1 or port > 65535:
        raise ValueError(f"invalid port {port!r} (expected 1..=65535)")
    return port


def check_no_leaks(root: pathlib.Path) -> None:
    for p in sorted(root.rglob("*")):
        if not p.is_file():
            continue
        raw = p.read_bytes()
        rel = p.relative_to(root)
        for marker in HOST_PATH_LEAKS_BYTES:
            if marker in raw:
                raise ValueError(f"host path leak ({marker.decode('ascii')}) in {rel}")
        for pat in SECRET_PATTERNS_BYTES:
            if pat.search(raw):
                raise ValueError(f"secret material detected in {rel}")


def config_schema(service: str, version: str, host_mode: str, port: int) -> dict:
    return {
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": f"{service} service config",
        "type": "object",
        "additionalProperties": False,
        "properties": {
            "service": {"type": "string", "const": service},
            "version": {"type": "string", "const": version},
            "host_mode": {"type": "string", "enum": list(HOST_MODES), "default": host_mode},
            "bind_host": {"type": "string", "default": "127.0.0.1"},
            "port": {"type": "integer", "minimum": 1, "maximum": 65535, "default": port},
            "queue_capacity": {"type": "integer", "minimum": 1, "maximum": 65536, "default": 64},
            "request_timeout_ms": {"type": "integer", "minimum": 10, "maximum": 300000, "default": 2000},
            "drain_timeout_ms": {"type": "integer", "minimum": 50, "maximum": 300000, "default": 2000},
            "slow_request_ms": {"type": "integer", "minimum": 1, "maximum": 300000, "default": 100},
            "telemetry_redact_default": {"type": "boolean", "const": True},
            "max_tenant_cardinality": {"type": "integer", "minimum": 1, "maximum": 10000, "default": 64},
            "secret_env_refs": {
                "type": "array",
                "items": {"type": "string", "pattern": "^[A-Z][A-Z0-9_]*$"},
                "default": [],
            },
        },
        "required": ["service", "version", "host_mode", "port", "telemetry_redact_default"],
    }


def provider_contract(service: str, version: str, host_mode: str, port: int) -> dict:
    return {
        "interface": PROVIDER_INTERFACE,
        "service": service,
        "version": version,
        "host_mode": host_mode,
        "lifecycle": ["init", "handle_request", "health", "readiness", "metrics", "drain", "shutdown"],
        "headers": {
            "trace_context": "traceparent",
            "tenant_id": "x-tenant-id",
            "request_id": "x-request-id",
        },
        "endpoints": DEFAULT_ENDPOINTS,
        "signals": DEFAULT_SIGNALS,
        "limits": {
            "port": port,
            "max_body_bytes": 16384,
            "request_timeout_ms": 2000,
            "drain_timeout_ms": 2000,
            "max_concurrency": 64,
        },
        "telemetry": {
            "structured_logs": "jsonl",
            "traces": "otlp-json",
            "metrics": "openmetrics",
            "redact_sensitive_by_default": True,
        },
        "security": {
            "non_root_uid": 65532,
            "readonly_rootfs": True,
            "no_new_privileges": True,
            "capabilities_dropped": ["ALL"],
            "tenant_isolation": "header_scoped_storage_partition",
        },
    }


def render_systemd_unit(service: str, bin_name: str, port: int) -> bytes:
    return (
        f"[Unit]\n"
        f"Description=Slime service {service}\n"
        f"After=network-online.target\n\n"
        f"[Service]\n"
        f"Type=simple\n"
        f"ExecStart=/opt/slime/services/{service}/current/bin/{bin_name} --port {port}\n"
        f"ExecReload=/bin/kill -HUP $MAINPID\n"
        f"KillSignal=SIGTERM\n"
        f"TimeoutStopSec=10\n"
        f"Restart=on-failure\n"
        f"RestartSec=200ms\n"
        f"DynamicUser=yes\n"
        f"NoNewPrivileges=yes\n"
        f"ProtectSystem=strict\n"
        f"ProtectHome=yes\n"
        f"PrivateTmp=yes\n"
        f"ReadWritePaths=/var/lib/{service}\n\n"
        f"[Install]\n"
        f"WantedBy=multi-user.target\n"
    ).encode("utf-8")


def render_containerfile(service: str, bin_name: str, port: int, bin_sha: str) -> bytes:
    return (
        f"# Minimal reproducible OCI container for {service} (sha256:{bin_sha})\n"
        f"FROM scratch\n"
        f"COPY bin/{bin_name} /{bin_name}\n"
        f"COPY config/config.schema.json /config/config.schema.json\n"
        f"COPY manifest.json /manifest.json\n"
        f"USER 65532:65532\n"
        f"EXPOSE {port}\n"
        f"STOPSIGNAL SIGTERM\n"
        f"# External probe: HTTP GET 127.0.0.1:{port}/health (liveness), /ready (readiness)\n"
        f"ENTRYPOINT [\"/{bin_name}\", \"--port\", \"{port}\"]\n"
    ).encode("utf-8")


def render_oci_config(service: str, bin_name: str, port: int) -> dict:
    return {
        "ociVersion": "1.2.0",
        "process": {
            "terminal": False,
            "user": {"uid": 65532, "gid": 65532},
            "args": [f"/{bin_name}", "--port", str(port)],
            "env": ["SLIME_TELEMETRY_REDACT=1"],
            "cwd": "/",
            "noNewPrivileges": True,
            "capabilities": {"bounding": [], "effective": [], "inheritable": [], "permitted": []},
        },
        "root": {"path": "rootfs", "readonly": True},
        "annotations": {
            "org.slime.service": service,
            "org.slime.provider": PROVIDER_INTERFACE,
            "org.slime.stop_signal": "SIGTERM",
            "org.slime.readiness_path": "/ready",
            "org.slime.health_path": "/health",
        },
    }


def render_request_adapter() -> bytes:
    return (
        "export function createRequestHandler(service) {\n"
        "  let draining = false;\n"
        "  let initialized = false;\n"
        "  return {\n"
        "    interface: 'slime.host.v1',\n"
        "    init: async () => {\n"
        "      if (typeof service.init === 'function') await service.init();\n"
        "      initialized = true;\n"
        "      return { interface: 'slime.host.v1', initialized };\n"
        "    },\n"
        "    health: () => ({ status: 200, body: { ok: true, draining, initialized } }),\n"
        "    readiness: () => {\n"
        "      if (draining) return { status: 503, body: { ready: false, draining: true } };\n"
        "      return service.readiness ? service.readiness() : { status: 200, body: { ready: true, draining: false } };\n"
        "    },\n"
        "    metrics: () => service.metrics ? service.metrics() : '',\n"
        "    drain: async () => { draining = true; if (service.drain) await service.drain(); },\n"
        "    shutdown: async () => { draining = true; if (service.close) await service.close(); },\n"
        "    handleRequest: async (req) => {\n"
        "      if (draining) return { status: 503, body: { error: 'draining' } };\n"
        "      return service.handleRequest(req);\n"
        "    },\n"
        "  };\n"
        "}\n"
    ).encode("utf-8")


def write_checksums(stage: pathlib.Path) -> str:
    manifest = stage / "SHA256SUMS"
    lines = []
    for p in sorted(stage.rglob("*")):
        if p.is_symlink() or not p.is_file() or p == manifest:
            continue
        rel = p.relative_to(stage).as_posix()
        lines.append(f"{sha256_file(p)}  ./{rel}\n")
    data = "".join(lines).encode("utf-8")
    manifest.write_bytes(data)
    return sha256_bytes(data)


def pack_deterministic_tar_gz(stage: pathlib.Path, archive_path: pathlib.Path, epoch: int) -> str:
    tar_path = archive_path.with_suffix("")
    prefix = stage.name
    with tarfile.open(tar_path, mode="w", format=tarfile.GNU_FORMAT) as tf:
        def add(p: pathlib.Path, arcname: str) -> None:
            st = p.lstat()
            info = tarfile.TarInfo(arcname)
            info.uid = 0
            info.gid = 0
            info.uname = ""
            info.gname = ""
            info.mtime = epoch
            if p.is_dir():
                info.type = tarfile.DIRTYPE
                info.mode = 0o755
                tf.addfile(info)
            else:
                info.type = tarfile.REGTYPE
                info.mode = 0o755 if (st.st_mode & 0o111) else 0o644
                info.size = st.st_size
                with p.open("rb") as fh:
                    tf.addfile(info, fh)
        add(stage, prefix)
        for p in sorted(stage.rglob("*")):
            add(p, f"{prefix}/{p.relative_to(stage).as_posix()}")

    with tar_path.open("rb") as src, archive_path.open("wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=9) as gz:
            shutil.copyfileobj(src, gz)

    with tar_path.open("rb") as src, gzip.open(archive_path, "rb") as gz:
        while True:
            block = src.read(1 << 20)
            if gz.read(1 << 20) != block:
                raise RuntimeError("archive failed gzip round-trip verification")
            if not block:
                break
    tar_path.unlink()
    digest = sha256_file(archive_path)
    archive_path.with_name(f"{archive_path.name}.sha256").write_text(
        f"{digest}  {archive_path.name}\n", encoding="utf-8"
    )
    return digest


def build_bundle(args: argparse.Namespace) -> dict:
    service = validate_service_name(args.service)
    version = validate_version(args.version)
    port = validate_port(args.port)
    src = args.artifact.resolve()
    if not src.is_file():
        raise FileNotFoundError(f"artifact not found: {src}")
    bin_name = src.name
    if any(ch in bin_name for ch in ("/", "\\", "\n", "\r", " ")):
        raise ValueError(f"unsafe artifact filename: {bin_name!r}")

    out_dir = args.out.resolve()
    bundle_name = f"{service}-{version}-{args.host_mode}"
    stage = out_dir / bundle_name
    if stage.exists():
        shutil.rmtree(stage)
    stage.mkdir(parents=True, exist_ok=True)

    bin_bytes = src.read_bytes()
    bin_sha = sha256_bytes(bin_bytes)
    mode = 0o755 if os.access(src, os.X_OK) else 0o644
    write_normalized(stage / "bin" / bin_name, bin_bytes, mode=mode)

    schema_bytes = canonical_json(config_schema(service, version, args.host_mode, port))
    write_normalized(stage / "config" / "config.schema.json", schema_bytes)
    contract_bytes = canonical_json(provider_contract(service, version, args.host_mode, port))
    write_normalized(stage / "provider-contract.json", contract_bytes)

    if args.host_mode == "native":
        write_normalized(stage / "supervisor" / f"{service}.service", render_systemd_unit(service, bin_name, port))
        write_normalized(stage / "supervisor" / "policy.json", canonical_json({
            "restart": "on-failure",
            "base_backoff_ms": 100,
            "max_backoff_ms": 5000,
            "max_restarts_in_window": 5,
            "drain_timeout_ms": 2000,
            "readiness_probe": {"path": "/ready", "timeout_ms": 1000, "interval_ms": 100},
        }))
    elif args.host_mode == "container":
        write_normalized(stage / "Containerfile", render_containerfile(service, bin_name, port, bin_sha))
        write_normalized(stage / "oci-config.json", canonical_json(render_oci_config(service, bin_name, port)))
    else:
        write_normalized(stage / "adapter.mjs", render_request_adapter())

    compatible = [validate_version(v.strip()) for v in args.compatible.split(",") if v.strip()]
    if version not in compatible:
        compatible.append(version)
    compatible = sorted(set(compatible))

    files_meta = []
    for p in sorted(stage.rglob("*")):
        if p.is_file():
            files_meta.append({
                "path": p.relative_to(stage).as_posix(),
                "sha256": sha256_file(p),
                "bytes": p.stat().st_size,
            })

    manifest = {
        "schema_version": SCHEMA_VERSION,
        "service": service,
        "version": version,
        "compatible_versions": compatible,
        "host_mode": args.host_mode,
        "provider_interface": PROVIDER_INTERFACE,
        "source_date_epoch": args.epoch,
        "artifact": f"bin/{bin_name}",
        "artifact_sha256": bin_sha,
        "config_schema_sha256": sha256_bytes(schema_bytes),
        "endpoints": DEFAULT_ENDPOINTS,
        "signals": DEFAULT_SIGNALS,
        "files": files_meta,
    }
    write_normalized(stage / "manifest.json", canonical_json(manifest))
    check_no_leaks(stage)
    sums_sha = write_checksums(stage)
    archive = out_dir / f"{bundle_name}.tar.gz"
    archive_sha = pack_deterministic_tar_gz(stage, archive, args.epoch)
    return {
        "ok": True,
        "bundle_dir": str(stage),
        "archive": str(archive),
        "archive_sha256": archive_sha,
        "checksums_sha256": sums_sha,
        "host_mode": args.host_mode,
        "version": version,
        "artifact_sha256": bin_sha,
        "archive_bytes": archive.stat().st_size,
    }


def verify_bundle(bundle_dir: pathlib.Path) -> dict:
    root = bundle_dir.resolve()
    sums_file = root / "SHA256SUMS"
    manifest_file = root / "manifest.json"
    if not sums_file.is_file() or not manifest_file.is_file():
        raise ValueError("bundle missing SHA256SUMS or manifest.json")
    expected: dict[str, str] = {}
    for line in sums_file.read_text(encoding="utf-8").splitlines():
        digest, rel = line.split("  ", 1)
        rel = rel.removeprefix("./")
        expected[rel] = digest
    actual: dict[str, str] = {}
    sizes: dict[str, int] = {}
    for p in sorted(root.rglob("*")):
        if p.is_symlink():
            raise ValueError(f"symlink forbidden in bundle: {p}")
        if p.is_file() and p != sums_file:
            rel = p.relative_to(root).as_posix()
            actual[rel] = sha256_file(p)
            sizes[rel] = p.stat().st_size
    if set(expected) != set(actual):
        missing = sorted(set(expected) - set(actual))
        extra = sorted(set(actual) - set(expected))
        raise ValueError(f"bundle file mismatch: missing={missing} extra={extra}")
    for rel, digest in expected.items():
        if actual[rel] != digest:
            raise ValueError(f"checksum mismatch for {rel}: expected={digest} actual={actual[rel]}")
    check_no_leaks(root)
    manifest = json.loads(manifest_file.read_text(encoding="utf-8"))
    if manifest.get("schema_version") != SCHEMA_VERSION:
        raise ValueError("unsupported manifest schema_version")
    if manifest.get("provider_interface") != PROVIDER_INTERFACE:
        raise ValueError("unsupported provider_interface")
    if manifest.get("host_mode") not in HOST_MODES:
        raise ValueError("invalid host_mode")
    validate_service_name(str(manifest.get("service", "")))
    validate_version(str(manifest.get("version", "")))
    artifact_rel = manifest.get("artifact", "")
    if artifact_rel not in actual or actual[artifact_rel] != manifest.get("artifact_sha256"):
        raise ValueError("manifest artifact_sha256 mismatch")
    schema_rel = "config/config.schema.json"
    if schema_rel not in actual or actual[schema_rel] != manifest.get("config_schema_sha256"):
        raise ValueError("manifest config_schema_sha256 mismatch")
    raw_files = manifest.get("files")
    if not isinstance(raw_files, list) or not raw_files:
        raise ValueError("manifest files[] must be a non-empty list")
    manifest_paths: set[str] = set()
    for entry in raw_files:
        if not isinstance(entry, dict):
            raise ValueError("manifest files[] entry must be an object")
        rel = entry.get("path", "")
        if rel in manifest_paths:
            raise ValueError(f"duplicate manifest files[] entry: {rel}")
        manifest_paths.add(rel)
        if rel not in actual or actual[rel] != entry.get("sha256") or sizes[rel] != entry.get("bytes"):
            raise ValueError(f"manifest files[] mismatch for {rel}")
    expected_non_manifest = set(actual) - {"manifest.json"}
    if manifest_paths != expected_non_manifest:
        raise ValueError("manifest files[] does not match bundle contents")
    return {
        "ok": True,
        "service": manifest["service"],
        "version": manifest["version"],
        "host_mode": manifest["host_mode"],
        "compatible_versions": manifest.get("compatible_versions", [manifest["version"]]),
        "files": len(actual),
    }


def switch_pointer(deploy_root: pathlib.Path, version: str | None, rollback: bool) -> dict:
    root = deploy_root.resolve()
    releases = (root / "releases").resolve()
    state_file = root / "state.json"
    history_file = root / "history.jsonl"
    state = json.loads(state_file.read_text(encoding="utf-8")) if state_file.is_file() else {"current": None, "previous": None}

    if rollback:
        target = state.get("previous")
        if not target:
            raise ValueError("no previous version available to roll back to")
        action = "rollback"
    else:
        if not version:
            raise ValueError("--version required for activate")
        target = validate_version(version)
        action = "activate"

    validate_version(str(target))
    target_dir = (releases / target).resolve()
    try:
        target_dir.relative_to(releases)
    except ValueError as exc:
        raise ValueError(f"release version escapes releases directory: {target!r}") from exc
    if not target_dir.is_dir():
        raise ValueError(f"release directory not found: {target_dir}")
    target_info = verify_bundle(target_dir)
    if target_info["version"] != target:
        raise ValueError(f"release manifest version {target_info['version']!r} != {target!r}")

    prev = state.get("current")
    if prev and prev != target and not rollback:
        prev_dir = (releases / prev).resolve()
        if prev_dir.is_dir():
            prev_info = verify_bundle(prev_dir)
            if target_info["service"] != prev_info["service"]:
                raise ValueError("cannot activate a different service over current release")
            if (
                target not in prev_info["compatible_versions"]
                and prev not in target_info["compatible_versions"]
            ):
                raise ValueError(f"version {target!r} is not declared compatible with current {prev!r}")

    new_state = {"current": target, "previous": prev if prev != target else state.get("previous")}
    tmp_link = root / ".current.tmp"
    if tmp_link.exists() or tmp_link.is_symlink():
        tmp_link.unlink()
    tmp_link.symlink_to(pathlib.Path("releases") / target)
    os.replace(tmp_link, root / "current")

    tmp_state = root / ".state.json.tmp"
    tmp_state.write_bytes(canonical_json(new_state))
    os.replace(tmp_state, state_file)

    with history_file.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({"action": action, "from": prev, "to": target}, sort_keys=True) + "\n")
    return {"ok": True, "action": action, "from": prev, "to": target}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    b = sub.add_parser("build", help="Build a reproducible service bundle")
    b.add_argument("--service", required=True)
    b.add_argument("--version", required=True)
    b.add_argument("--artifact", type=pathlib.Path, required=True)
    b.add_argument("--host-mode", choices=HOST_MODES, required=True)
    b.add_argument("--port", type=int, default=8080)
    b.add_argument("--compatible", default="")
    b.add_argument("--epoch", type=int, default=0)
    b.add_argument("--out", type=pathlib.Path, required=True)

    v = sub.add_parser("verify", help="Verify checksums, manifest, and leak guards")
    v.add_argument("bundle_dir", type=pathlib.Path)

    a = sub.add_parser("activate", help="Atomically switch current symlink to a verified release")
    a.add_argument("--deploy-root", type=pathlib.Path, required=True)
    a.add_argument("--version", required=True)

    r = sub.add_parser("rollback", help="Atomically restore previous verified release")
    r.add_argument("--deploy-root", type=pathlib.Path, required=True)

    args = parser.parse_args(argv)
    if args.cmd == "build":
        res = build_bundle(args)
    elif args.cmd == "verify":
        res = verify_bundle(args.bundle_dir)
    elif args.cmd == "activate":
        res = switch_pointer(args.deploy_root, args.version, rollback=False)
    else:
        res = switch_pointer(args.deploy_root, None, rollback=True)
    print(json.dumps(res, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
