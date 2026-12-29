"""Compare the shared native sources of an extracted kit with its checkout."""
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2] / "runtime"
RUNTIMES = ("c", "native", "io", "tasks", "record", "checkpoint", "store", "app", "tls")
SUFFIXES = {".h", ".c", ".hpp", ".m"}
SMOKE_SOURCE = Path("slime-rt-native/test_streams.c")


def check(runtime):
    errors = []
    sources = drivers = 0
    for name in RUNTIMES:
        folder = "slime-rt-" + name
        for path in sorted((ROOT / folder).iterdir()):
            if path.suffix not in SUFFIXES or not path.is_file():
                continue
            installed = runtime / folder / path.name
            if path.match("test_*.c") and path.relative_to(ROOT) != SMOKE_SOURCE:
                drivers += 1
                if b"int main(" not in path.read_bytes():
                    errors.append(f"review shared runtime source {folder}/{path.name}")
                if installed.exists():
                    errors.append(f"standalone test in kit {folder}/{path.name}")
            elif not installed.is_file() or path.read_bytes() != installed.read_bytes():
                errors.append(f"missing or modified runtime source {folder}/{path.name}")
            else:
                sources += 1
    if errors:
        raise SystemExit("\n".join(errors))
    print(f"Verified {sources} runtime sources byte-for-byte, {drivers} local test drivers")


if __name__ == "__main__":
    check(Path(sys.argv[1]))
