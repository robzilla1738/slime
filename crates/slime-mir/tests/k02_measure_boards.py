"""Build, emulate in QEMU, and trace all 20 K02 control loops on Cortex-M4 and FE310."""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
LOOPS_DIR = Path(__file__).resolve().parent / "k02_loops"
BUILD_PY = ROOT / "tools/freestanding/build.py"
SLIME_BIN = os.environ.get("SLIME_BIN", "target/debug/slime")
OUT_ROOT = Path(os.environ.get("K02_OUT_DIR", str(ROOT / "target/k02_boards")))
BOARDS = ("mps2-an386", "sifive_e")
QEMU = {"mps2-an386": "qemu-system-arm", "sifive_e": "qemu-system-riscv32"}

U32 = 0xFFFF_FFFF


def mask32(x: int) -> int:
    return x & U32


def oracle_step(name: str, state: int, sample: int) -> int:
    if name == "c01_fixed_sum":
        acc = state
        for i in range(16):
            acc = mask32(acc + mask32(sample + i))
        return acc
    if name == "c02_countdown_decay":
        acc = mask32(state + sample)
        for _ in range(12):
            acc = mask32(acc - (acc >> 3))
        return acc
    if name == "c03_stride2_mix":
        acc = state
        for i in range(0, 32, 2):
            acc = mask32(acc + (sample ^ i))
        return acc
    if name == "c04_stride3_hash":
        h = state ^ sample
        for i in range(0, 27, 3):
            h = mask32(mask32(h * 1103515245) + (12345 ^ i))
        return h
    if name == "c05_crc8_byte":
        crc = (state ^ sample) & 0xFF
        for _ in range(8):
            if crc & 0x80:
                crc = ((crc << 1) ^ 0x07) & 0xFF
            else:
                crc = (crc << 1) & 0xFF
        return crc
    if name == "c06_popcount_loop":
        x = state ^ sample
        return sum((x >> i) & 1 for i in range(16))
    if name == "c07_branch_clamp_loop":
        v = state & 0xFF
        delta = sample & 0x1F
        for _ in range(12):
            v = mask32(v + delta)
            if v > 240:
                v = 240
            elif v < 16:
                v = 16
        return v
    if name == "c08_pid_window":
        integ = state & 0xFFFF
        target = mask32((sample & 0xFF) * 16)
        for _ in range(8):
            err = mask32(target - (integ >> 2))
            integ = mask32(integ + (err >> 1))
            if integ > 4096:
                integ = 4096
        return integ
    if name == "c09_moving_avg_div":
        total = state
        div = mask32((sample & 7) + 3)
        for i in range(10):
            total = mask32(total + mask32(i * div))
        return total // div
    if name == "c10_pwm_ramp":
        duty = state & 0xFF
        step_sz = mask32((sample & 7) + 1)
        for i in range(16):
            duty = mask32(duty + step_sz) if i < 8 else mask32(duty - step_sz)
        return duty & 0xFF
    if name == "c11_nested_4x4":
        acc = state
        for r in range(4):
            for c in range(4):
                acc = mask32(acc + mask32(sample + mask32(r * 4 + c)))
        return acc
    if name == "c12_nested_triangular":
        acc = state
        for i in range(6):
            for j in range(i):
                acc = mask32(acc + mask32((sample ^ i) + j))
        return acc
    if name == "c13_early_exit_search":
        target = mask32((sample & 0x1F) + 1)
        for i in range(16):
            probe = mask32(state + mask32(i * 7)) & 0x1F
            if probe == target:
                return i
        return 16
    if name == "c14_debounce_filter":
        hist = state & 0xFF
        high = 0
        for i in range(8):
            bit = (sample >> i) & 1
            hist = ((hist << 1) | bit) & 0xFF
            if (hist & 0x07) == 0x07:
                high = mask32(high + 1)
        return high
    if name == "c15_gcd_bounded":
        a = mask32(state + 89)
        b = mask32((sample & 0x3F) + 1)
        for _ in range(8):
            if b == 0:
                break
            a, b = b, a % b
        return a
    if name == "c16_parity_fold":
        x = state ^ sample
        p = 0
        for _ in range(8):
            nib = x & 0xF
            p = p ^ nib ^ (nib >> 2)
            x >>= 4
        return p & 0xF
    if name == "c17_kalman_1d_int":
        est = state & 0xFFFF
        meas = mask32((sample & 0xFF) * 64)
        p = 256
        for _ in range(6):
            k = mask32(p * 16) // mask32(p + 64)
            est = mask32(est + (mask32(mask32(meas - est) * k) >> 4))
            p = mask32((mask32(mask32(16 - k) * p) >> 4) + 8)
        return est & 0xFFFF
    if name == "c18_uart_checksum":
        s1 = state & 0xFF
        s2 = (state >> 8) & 0xFF
        for i in range(12):
            b = mask32(sample + mask32(i * 13)) & 0xFF
            s1 = mask32(s1 + b)
            if s1 >= 255:
                s1 = mask32(s1 - 255)
            s2 = mask32(s2 + s1)
            if s2 >= 255:
                s2 = mask32(s2 - 255)
        return mask32((s2 << 8) | s1)
    if name == "c19_isqrt_newton":
        n = mask32(mask32((state & 0xFFF) + mask32(sample * 17)) + 16)
        x = mask32((n >> 1) + 1)
        for _ in range(8):
            nxt = mask32(x + (n // x)) >> 1
            x = 1 if nxt == 0 else nxt
        return x
    if name == "c20_two_stage_pipeline":
        def mix(a: int, v: int) -> int:
            t = a ^ v
            return mask32(mask32(t * 33) + (v >> 1))
        acc = state
        for i in range(8):
            acc = mix(acc, mask32(sample + i))
        for j in range(8):
            acc = mix(acc, acc ^ j)
        return acc
    raise KeyError(name)


# Input sequence of bytes fed over UART; the final sample runs with the warmed
# device `state` so stateful clamp/branch loops hit their true worst-case path.
WORST_SEQ = {
    "c05_crc8_byte": [0xFF],
    "c07_branch_clamp_loop": [0x1F, 0x1F],  # tick 1 warms state to 240; tick 2 hits clamp on all 12 steps.
    "c08_pid_window": [0xFF],
    "c09_moving_avg_div": [0x04],
    "c13_early_exit_search": [0x00],  # probe starts 0, step 7 mod 32 hits 1 only at i=23 -> full 16 miss.
    "c14_debounce_filter": [0xFF],
    "c15_gcd_bounded": [0x36],  # 89 and 55 (Fibonacci pair -> maximum Euclidean steps).
    "c18_uart_checksum": [0xFF],
    "c19_isqrt_newton": [0xFF],
}


def find_symbol_range(elf: Path, symbol: str) -> tuple[int, int]:
    out = subprocess.check_output(["llvm-nm", "-S", "--numeric-sort", str(elf)], text=True)
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 4 and parts[3] == symbol:
            start = int(parts[0], 16)
            size = int(parts[1], 16)
            return start, start + size
    raise ValueError(f"symbol {symbol} not found in {elf}")


def parse_qemu_trace(trace_text: str, start: int, end: int) -> list[int]:
    """Reconstruct executed instruction addresses inside [start, end) from -d in_asm,exec,nochain."""
    tb_insns: dict[int, list[int]] = {}
    exec_addrs: list[int] = []
    cur_tb_addr: int | None = None
    cur_insns: list[int] = []
    insn_re = re.compile(r"^0x([0-9a-fA-F]+):\s+")
    trace_re = re.compile(r"^Trace \d+: 0x[0-9a-fA-F]+ \[[0-9a-fA-F]+/([0-9a-fA-F]+)/")

    for line in trace_text.splitlines():
        if line.startswith("IN:"):
            if cur_tb_addr is not None and cur_insns:
                tb_insns[cur_tb_addr] = cur_insns
            cur_tb_addr = None
            cur_insns = []
            continue
        m_insn = insn_re.match(line)
        if m_insn:
            addr = int(m_insn.group(1), 16)
            if start <= addr < end:
                if cur_tb_addr is None:
                    cur_tb_addr = addr
                cur_insns.append(addr)
            continue
        m_tr = trace_re.match(line)
        if m_tr:
            if cur_tb_addr is not None and cur_insns:
                tb_insns[cur_tb_addr] = cur_insns
                cur_tb_addr = None
                cur_insns = []
            pc = int(m_tr.group(1), 16)
            if pc in tb_insns:
                exec_addrs.extend(tb_insns[pc])
    if cur_tb_addr is not None and cur_insns:
        tb_insns[cur_tb_addr] = cur_insns
    return exec_addrs


def run_qemu_and_trace(
    board: str, elf: Path, samples: list[int], expected: list[int], start: int, end: int, trace_path: Path
) -> tuple[int, int, int, list[int]]:
    cmd = [
        QEMU[board], "-M", board, "-display", "none", "-serial", "stdio",
        "-monitor", "none", "-nic", "none",
        "-d", "in_asm,exec,nochain",
        "-dfilter", f"0x{start:x}..0x{end:x}",
        "-D", str(trace_path),
        "-kernel", str(elf),
    ]
    last_val = 0
    peak_hw = 0
    missed = 0
    tb_insns: dict[int, list[int]] = {}
    calls: list[list[int]] = []
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as vm:
        try:
            assert vm.stdout is not None and vm.stdin is not None
            marker = vm.stdout.read(1)
            if marker != b">":
                raise RuntimeError(f"{board} {elf}: missing startup marker (got {marker!r})")
            for idx, (sample, want) in enumerate(zip(samples, expected)):
                vm.stdin.write(bytes([sample]))
                vm.stdin.flush()
                line = vm.stdout.read(27)
                if not re.fullmatch(rb"[0-9A-F]{8} [0-9A-F]{8} [0-9A-F]{8}\n", line):
                    raise RuntimeError(f"{board} {elf}: bad UART output {line!r}")
                val, used, missed = (int(w, 16) for w in line.split())
                if val != want:
                    raise RuntimeError(f"{board} {elf} tick {idx}: got 0x{val:x}, want 0x{want:x}")
                last_val = val
                peak_hw = max(peak_hw, used)
        finally:
            vm.terminate()
            vm.wait(timeout=5)
    trace_text = trace_path.read_text()
    exec_addrs = parse_qemu_trace(trace_text, start, end)
    # Split concatenated tick traces at each entry to `start`.
    for addr in exec_addrs:
        if addr == start:
            calls.append([])
        if calls:
            calls[-1].append(addr)
    _ = tb_insns
    if not calls:
        raise RuntimeError(f"{board} {elf}: empty QEMU trace for step 0x{start:x}..0x{end:x}")
    worst_call = max(calls, key=len)
    return last_val, peak_hw, missed, worst_call


def main() -> int:
    OUT_ROOT.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    env["SLIME_BIN"] = SLIME_BIN
    sources = sorted(LOOPS_DIR.glob("c*.slime"))
    if len(sources) != 20:
        raise SystemExit(f"expected 20 control loops, got {len(sources)}")

    manifest_path = OUT_ROOT / "results.jsonl"
    records = []
    for src in sources:
        name = src.stem
        samples = WORST_SEQ.get(name, [0xA5])
        state = 0
        expected = []
        for s in samples:
            state = oracle_step(name, state, s)
            expected.append(state)
        want = expected[-1]
        for board in BOARDS:
            out_dir = OUT_ROOT / board / name
            subprocess.run(
                [sys.executable, "-B", str(BUILD_PY), "--board", board, "--out", str(out_dir), str(src)],
                env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            elf = out_dir / "device.elf"
            report = json.loads((out_dir / "device.json").read_text())
            start, end = find_symbol_range(elf, "step")
            dump = subprocess.check_output(["llvm-objdump", "-d", str(elf)], text=True)
            dump_path = out_dir / "step.objdump"
            lines = []
            keep = False
            for ln in dump.splitlines():
                if not keep:
                    if ln.strip().endswith("<step>:"):
                        keep = True
                        lines.append(ln)
                else:
                    if not ln.strip():
                        break
                    lines.append(ln)
            dump_path.write_text("\n".join(lines) + "\n")

            trace_path = out_dir / "qemu_step.trace"
            got, stack_hw, missed, exec_addrs = run_qemu_and_trace(board, elf, samples, expected, start, end, trace_path)
            if missed != 0:
                raise SystemExit(f"{board} {name}: missed {missed} deadline ticks")
            if not (0 < stack_hw <= report["stack_bound"] <= report["stack_reserved"]):
                raise SystemExit(f"{board} {name}: invalid stack {stack_hw} vs {report['stack_bound']}")

            addrs_path = out_dir / "exec_addrs.json"
            addrs_path.write_text(json.dumps(exec_addrs))
            rec = {
                "board": board,
                "loop": name,
                "samples": samples,
                "expected": want,
                "observed": got,
                "stack_high_water": stack_hw,
                "stack_bound": report["stack_bound"],
                "app_frame_bytes": report["frames"]["application"]["step"],
                "flash_bytes": report["flash_bytes"],
                "elf_sha256": report["sha256"]["device.elf"],
                "step_start": start,
                "step_end": end,
                "exec_count": len(exec_addrs),
                "trace_sha256": hashlib.sha256(trace_path.read_bytes()).hexdigest(),
                "objdump_path": str(dump_path),
                "addrs_path": str(addrs_path),
            }
            records.append(rec)
            print(
                f"{board:10s} {name:24s} ok  val=0x{got:08x}  "
                f"insns={len(exec_addrs):4d}  stack={stack_hw}/{report['stack_bound']}B  flash={report['flash_bytes']}B"
            )

    manifest_path.write_text("\n".join(json.dumps(r) for r in records) + "\n")
    print(f"wrote {len(records)} records to {manifest_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
