"""Build an allocator-free board image from a Slime step function."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from typing import NamedTuple

DEVICE = Path(__file__).resolve().parents[2] / "runtime/slime-rt-freestanding"


class Board(NamedTuple):
    triple: str
    cpu: tuple[str, ...]
    interrupt_bytes: int


# Cortex-M: 8 hardware registers, optional FP state (18 words), alignment.
# FE310: machine trap stub saves 16 registers. Neither allows ISR nesting.
BOARDS = {
    "mps2-an386": Board("thumbv7em-none-eabihf", ("-mcpu=cortex-m4",), 112),
    "sifive_e": Board("riscv32-unknown-none-elf", ("-march=rv32imac_zicsr", "-mabi=ilp32"), 64),
}


def run(*command):
    return subprocess.check_output(command, text=True)


def frames(obj):
    result = {}
    for line in obj.with_suffix(".su").read_text().splitlines():
        path, size, kind = line.split("\t")
        name = path.rsplit(":", 1)[1]
        if kind != "static" or name in result:
            raise ValueError(f"unbounded or ambiguous stack usage for {name}: {kind}")
        result[name] = int(size)
    if not result:
        raise ValueError("missing static stack records")
    return result


def compile_ir(board, source, obj):
    run("clang", "-target", board.triple, *board.cpu, "-Oz", "-ffreestanding",
        "-ffunction-sections", "-fstack-usage", "-c", source, "-o", obj)
    return frames(obj)


def check_interface(header):
    # The image driver takes a fixed-width, value-only ABI. Never rely on the
    # linker to diagnose mismatched parameter types across two objects.
    signature = r"uint32_t step\(uint32_t \w+, uint32_t \w+\);"
    if not re.search(rf"^{signature}$", header, flags=re.MULTILINE):
        raise ValueError("board entry requires pub fn step(state: u32, sample: u32) -> u32")


def build(args, work):
    board = BOARDS[args.board]
    app = work / "program"
    run(os.getenv("SLIME_BIN", "slime"), "build", "--target", "native", "--lib",
        "--target-triple", board.triple, "--release", "--opt", "size", "--emit-llvm",
        "--out", app, args.source)
    ir, = app.glob("*.ll")
    check_interface(ir.with_suffix(".h").read_text())
    # Guard against an older compiler or a malformed ABI. The only external
    # service allowed by this core is a nonreturning device panic.
    symbols = run("llvm-nm", "--undefined-only", "--just-symbol-name", *app.glob("*.o"))
    imports = set(symbols.split())
    if imports - {"__slime_trap"}:
        raise ValueError(f"unsupported device runtime requirements: {sorted(imports)}")
    startup = work / "start.o"
    core = work / "core.o"
    program = work / "program.o"
    mode = ["-DSAMPLE_TICK"] if args.input == "tick" else []
    if args.panic == "break":
        mode.append("-DPANIC_BREAK")
    run("clang", "-target", board.triple, *board.cpu, *mode, "-c",
        DEVICE / f"{args.board}.S", "-o", startup)
    core_frames = compile_ir(board, DEVICE / "core.ll", core)
    app_frames = compile_ir(board, ir, program)
    if "step" not in app_frames or "boot" not in core_frames or "on_tick" not in core_frames:
        raise ValueError("incomplete stack record")
    # No recursive or unresolved calls are admitted by the compiler. The ISR
    # only calls the leaf UART reader. Count even mutually exclusive frames.
    bound = sum(app_frames.values()) + sum(core_frames.values()) + board.interrupt_bytes
    if bound > args.stack:
        raise ValueError(f"static stack bound {bound} exceeds reservation {args.stack}")
    slime_bin = os.getenv("SLIME_BIN", "slime")
    app_stack_budget = args.stack - sum(core_frames.values())
    bounds_cmd = [
        slime_bin, "check", "--bounds",
        "--bounds-chip", args.board,
        "--bounds-entry", "step",
        "--no-alloc",
        "--max-stack", str(app_stack_budget),
        "--json",
    ]
    if args.max_steps is not None:
        bounds_cmd.extend(["--max-steps", str(args.max_steps)])
    if args.max_time_ns is not None:
        bounds_cmd.extend(["--max-time-ns", str(args.max_time_ns)])
    if args.max_alloc is not None:
        bounds_cmd.extend(["--max-alloc", str(args.max_alloc)])
    bounds_cmd.append(str(args.source))
    bounds_proc = subprocess.run(bounds_cmd, capture_output=True, text=True, check=False)
    if bounds_proc.returncode != 0:
        detail = bounds_proc.stderr.strip() or bounds_proc.stdout.strip()
        raise ValueError(f"static bounds verification failed: {detail}")
    bounds_payload = json.loads(bounds_proc.stdout)
    reports = bounds_payload.get("bounds") or []
    step_report = next((r for r in reports if r.get("func") == "step"), None)
    if step_report is None:
        raise ValueError("static bounds verification missing report for `step`")
    call_chain = step_report.get("stack_call_chain") or []
    missing_su = [fn for fn in call_chain if fn not in app_frames]
    machine_su = None
    if not missing_su:
        su_proc = subprocess.run(
            [*bounds_cmd[:-1], "--stack-usage", str(work / "program.su"), str(args.source)],
            capture_output=True, text=True, check=False,
        )
        if su_proc.returncode != 0:
            detail = su_proc.stderr.strip() or su_proc.stdout.strip()
            raise ValueError(f"machine stack-usage verification failed: {detail}")
        machine_su = json.loads(su_proc.stdout).get("machine_stack")
    image = work / "device.elf"
    run("ld.lld", "--no-undefined", "--gc-sections", "--no-relax",
        f"--defsym=STACK_BYTES={args.stack}", "-T", DEVICE / f"{args.board}.ld",
        "-T", DEVICE / "device.ld", startup, core, program, "-o", image)
    unresolved = run("llvm-nm", "--undefined-only", "--just-symbol-name", image).split()
    if unresolved:
        raise ValueError(f"unresolved symbols: {unresolved}")
    binary = work / "device.bin"
    run("llvm-objcopy", "-O", "binary", image, binary)
    flash = binary.stat().st_size
    if args.max_flash is not None and flash > args.max_flash:
        raise ValueError(f"flash size {flash} exceeds limit {args.max_flash}")
    report = {
        "input": args.input, "board": args.board, "target": board.triple, "interrupt_frame": board.interrupt_bytes,
        "stack_reserved": args.stack, "stack_bound": bound,
        "frames": {"core": core_frames, "application": app_frames},
        "requires": sorted(imports), "undefined": unresolved, "flash_bytes": flash,
        "panic": args.panic, "allocator": False, "scheduler": False,
        "sha256": {f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in (image, binary)},
        "bounds": {
            "report": step_report,
            "machine_stack": machine_su,
            "machine_stack_su_verified": machine_su is not None,
            "machine_stack_inlined_omitted": missing_su,
        },
    }
    # Do not publish a partial image after a compiler, linker or budget failure.
    args.out.mkdir(parents=True, exist_ok=True)
    for f in (image, binary):
        (args.out / f.name).write_bytes(f.read_bytes())
    (args.out / "device.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"{args.board} {args.source.name}: {flash} B flash, stack <= {bound}/{args.stack} B")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("--board", choices=BOARDS, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--stack", type=int, default=1024)
    parser.add_argument("--input", choices=["uart", "tick"], default="uart")
    parser.add_argument("--panic", choices=["halt", "break"], default="halt")
    parser.add_argument("--max-flash", type=int)
    parser.add_argument("--max-steps", type=int)
    parser.add_argument("--max-time-ns", type=int)
    parser.add_argument("--max-alloc", type=int)
    args = parser.parse_args()
    if not 0 < args.stack < 2**32 or args.stack % 16:
        parser.error("--stack requires a positive multiple of 16")
    try:
        with tempfile.TemporaryDirectory(prefix="slime-device-") as temp:
            build(args, Path(temp))
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
