"""Run under xvfb-run or an isolated X11 session. Exercise real GTK controls."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

require_emoji = "--require-emoji-fonts" in sys.argv[2:]
binary = Path(sys.argv[1])
fixtures = Path("packages/lens_core/fixtures")
lines = (fixtures / "sample.jsonl").read_bytes().splitlines()
snapshots = Path(os.environ.get("LENS_SCREENSHOTS", binary.parent))
snapshots.mkdir(exist_ok=True, parents=True)


def check_emoji_fonts():
    missing = []
    for cp, name in [("1f680", "U+1F680"), ("1f525", "U+1F525")]:
        out = subprocess.check_output(["fc-list", f":charset={cp}"], text=True, timeout=10).strip()
        if not out:
            missing.append(name)
    if missing:
        msg = f"Host fontconfig lacks glyphs for {', '.join(missing)} (install fonts-noto-color-emoji on Linux)"
        print("FONT_COVERAGE MISSING:", msg)
        if require_emoji:
            raise AssertionError(msg)
    else:
        print("FONT_COVERAGE OK: U+1F680, U+1F525")


def x(*args):
    return subprocess.check_output(["xdotool", *map(str, args)], timeout=10).strip().decode()


def wait_for(check):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            result = check()
            if result:
                return result
        except subprocess.CalledProcessError:
            pass
        time.sleep(.1)
    raise AssertionError("X11 state not reached")


def key(*keys):
    x("key", "--delay", "65", *keys)


def copy():
    key("ctrl+c")
    time.sleep(.1)
    return subprocess.check_output(["xclip", "-selection", "clipboard", "-o"],
                                   stderr=subprocess.PIPE, timeout=4)


def focus(name):
    window = wait_for(lambda: x("search", "--onlyvisible", "--name", f"^{name}$"))
    x("windowfocus", "--sync", window)
    return window


def screenshot(window, name):
    time.sleep(.2)
    subprocess.run(["import", "-window", window, snapshots / f"{name}.png"], timeout=10, check=True)


def run(path, check):
    with subprocess.Popen([binary, path]) as child:
        try:
            window = focus("Lens")
            x("mousemove", "1190", "905")
            # Ingestion runs in GTK idle callbacks. Wait until an actual first
            # record is selectable instead of assuming a fixed disk latency.
            with path.open("rb") as source:
                first = source.readline().rstrip(b"\r\n")
            wait_for(lambda: copy() == first)
            check(window)
            rss = next(line for line in Path(f"/proc/{child.pid}/status").read_text().splitlines()
                       if line.startswith("VmHWM:"))
            print(path.name, rss)
        finally:
            child.terminate()
            child.wait(timeout=10)


def export(window, name):
    key("ctrl+e")
    focus("Export records")
    time.sleep(.4)
    key("ctrl+l", "ctrl+a")
    dest = root / name
    x("type", str(dest))
    key("Return")
    wait_for(dest.exists)
    x("windowfocus", "--sync", window)
    return dest.read_bytes()


def sample(window):
    screenshot(window, "sample")
    assert copy() == lines[0]
    key(*(["Right"] * 6))
    assert copy() == lines[6]
    screenshot(window, "spike")
    expected = [line for line in lines if 1700000005000 <= json.loads(line)["ts_ms"] < 1700000006000]
    assert export(window, "export.jsonl") == b"".join(line + b"\n" for line in expected)
    key("Escape", "ctrl+f")
    x("type", "storage")
    time.sleep(.3)
    x("mousemove", "--window", window, 205, 92, "click", 1)
    assert copy() == lines[6]  # WARN disabled
    screenshot(window, "filtered")
    key("ctrl+f", "ctrl+a")
    x("type", "nonexistent-component")
    time.sleep(.3)
    assert export(window, "no-matches.jsonl") == b""


def large(window):
    key("End")
    assert copy() == lines[-1]
    key("Up")
    assert copy() == lines[-2]
    screenshot(window, "last")


def edge(window):
    assert json.loads(copy())["component"] == "init"
    screenshot(window, "diagnostics")


check_emoji_fonts()
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    run(fixtures / "sample.jsonl", sample)
    run(fixtures / "edge_cases.jsonl", edge)
    path = root / "large.jsonl"
    path.write_bytes((b"\n".join(lines) + b"\n") * 5000)
    run(path, large)
    print("Lens X11 selection, severity, component, spike export, clipboard and 100,000-row paging passed")
