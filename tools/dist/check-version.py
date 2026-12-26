"""Check release inputs against Cargo without changing historical evidence."""
import subprocess
import sys
import tomllib
from pathlib import Path

dist = Path(__file__).resolve().parent
root = dist.parents[1]
version = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"]
wasm = tomllib.loads((root / "crates/slime-wasm/Cargo.toml").read_text())["package"]["version"]
cli = subprocess.check_output([sys.argv[1], "--version"], text=True).strip()
if wasm != version or cli != f"slime {version}":
    sys.exit(f"Version mismatch: workspace {version}, browser {wasm}, CLI {cli!r}")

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
print(f"Slime {version} matches the workspace, browser compiler and distribution manifests")
