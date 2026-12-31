"""Verify actual COFF trap calls with lld-link and LLVM's object tools.

Run with a freshly built Slime CLI as the only argument.
"""

from pathlib import Path
import re
import subprocess
import sys
import tempfile


MSVC = "x86_64-pc-windows-msvc"
HOST = """
int _write(int fd, const char *data, unsigned n) { return (int)n; }
__declspec(noreturn) void _exit(int code) { __builtin_trap(); }
#ifdef OVERRIDE
__declspec(noreturn) void __slime_trap(int code) { __builtin_trap(); }
#endif
"""


def run(directory, *args):
    return subprocess.run(
        args, cwd=directory, check=True, stdout=subprocess.PIPE, text=True
    ).stdout


def build(directory, cli, name, target, out):
    src = f"{name}.slime"
    (directory / src).write_text(
        f'@export("{name}_checked")\npub fn {name}_checked(x:i32)->i32 {{ x + 17i32 }}\n'
    )
    run(directory, cli, "build", src, "--lib", "--target", "native",
        "--target-triple", target, "--release", "--out", out)
    return f"{out}/lib{name}.a"


def verify_image(directory, archives, override):
    # Keep both implementations visible. Check actual call destinations,
    # since the mere presence of a host symbol does not prove it won.
    mode = "override" if override else "fallback"
    run(directory, "lld-link", "/dll", "/noentry", "/nodefaultlib",
        "/opt:noref,noicf", "/out:image.dll", "/map:image.map",
        "/export:east_checked", "/export:west_checked", f"{mode}.obj", *archives)
    symbols = {}
    for line in (directory / "image.map").read_text().splitlines():
        fields = line.split()
        if (len(fields) >= 4 and fields[0].startswith("0001:")
                and re.fullmatch(r"[0-9a-fA-F]+", fields[2])):
            symbols.setdefault(fields[1], set()).add(int(fields[2], 16))
    reports = symbols["__slime_trap_report"]
    assert len(reports) == 2, symbols
    addresses = sorted(set().union(*symbols.values()))
    asm = run(directory, "llvm-objdump", "-d", "--no-show-raw-insn",
              "--x86-asm-syntax=intel", "image.dll")
    calls = {}
    for src, dst in re.findall(r"([0-9a-f]+):\s+(?:call|jmp)\s+0x([0-9a-f]+)", asm):
        owner = max(addr for addr in addresses if addr <= int(src, 16))
        calls.setdefault(owner, set()).add(int(dst, 16))
    used = set()
    for name in ["east_checked", "west_checked"]:
        start, = symbols[name]
        report, = calls[start] & reports
        used.add(report)
    assert used == reports, asm
    for report in reports:
        targets = calls[report] - symbols["__slime_write"]
        target, = targets
        if override:
            assert targets == symbols["__slime_trap"], asm
        else:
            assert symbols["_exit"] == calls[target], asm
    print(mode, *archives)


def main(cli):
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        (directory / "host.c").write_text(HOST)
        archives = []
        for name in ["east", "west"]:
            archive = build(directory, cli, name, MSVC, name)
            archives.append(archive)
            relocs = run(directory, "llvm-readobj", "--relocations", archive)
            for symbol in ["__slime_trap_report", "__slime_trap", "_exit"]:
                assert f"IMAGE_REL_AMD64_REL32 {symbol} " in relocs, relocs
        for override in [True, False]:
            mode = "override" if override else "fallback"
            defines = ["-DOVERRIDE"] if override else []
            run(directory, "clang", f"--target={MSVC}", "-ffreestanding", "-O1",
                *defines, "-c", "host.c", "-o", f"{mode}.obj")
            for order in [archives, archives[::-1]]:
                verify_image(directory, order, override)
        elf = build(directory, cli, "east", "x86_64-unknown-linux-gnu", "elf")
        nm = run(directory, "llvm-nm", elf)
        assert re.search(r"\bW __slime_trap$", nm, re.MULTILINE), nm


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
