"""Check release inputs against Cargo without changing historical evidence."""
import subprocess
import sys
import tomllib
from pathlib import Path

dist = Path(__file__).resolve().parent
root = dist.parents[1]
version = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"]
cli = subprocess.check_output([sys.argv[1], "--version"], text=True).strip()
if cli != f"slime {version}":
    sys.exit(f"Version mismatch: workspace {version}, CLI {cli!r}")

# Standalone C builds use this header when the compiler is not driving Clang.
header = root / "runtime/slime-rt-c/slime_version.h"
if f'#define SLIME_COMPILER_VERSION "{version}"' not in header.read_text().splitlines():
    sys.exit(f"{header} must identify Slime {version}")

# The browser compiler and native HTTP library are standalone workspaces.
# A warm host can hide a broken lockfile if an older archive already exists.
components = {"slime-wasm": "crates/slime-wasm", "slime-net-ffi": "crates/slime-net/ffi"}
for name, directory in components.items():
    package = tomllib.loads((root / directory / "Cargo.toml").read_text())["package"]
    if package["name"] != name or package["version"] != version:
        sys.exit(f"{directory} does not identify {name} {version}")

locked = tomllib.loads((root / "Cargo.lock").read_text())["package"]
local = {p["name"] for p in locked if "source" not in p} | set(components)
for directory in [".", *components.values(), "apps/order_service/slime_server"]:
    path = root / directory / "Cargo.lock"
    packages = tomllib.loads(path.read_text())["package"]
    for package in packages:
        if "source" not in package and package["name"] in local and package["version"] != version:
            sys.exit(f"{path}: expected {package['name']} {version}, found {package['version']}")

release = f"https://github.com/robzilla1738/slime/releases/download/v{version}/slime-{version}"
inputs = {
    "install.sh": [f'VERSION="${{SLIME_VERSION:-{version}}}"'],
    "install.ps1": [f'[string]$Version = "{version}",'],
    "homebrew/slime.rb": [f'version "{version}"'],
    "winget/SlimeLang.Slime.yaml": [
        f"PackageVersion: {version}",
        f"InstallerUrl: {release}-windows-x86_64.zip",
        f"InstallerUrl: {release}-windows-arm64.zip",
    ],
}
for path, required in inputs.items():
    lines = {line.strip() for line in (dist / path).read_text().splitlines()}
    for line in required:
        if line not in lines:
            sys.exit(f"{path} is missing {line!r}")
print(f"Slime {version} matches the workspace, lockfiles, browser, native runtime, HTTP library and distribution versions")
