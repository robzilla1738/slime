"""K01 end-to-end verification: trust boundary audit, SVD drift checks,
Xtensa SVD010 guard, @linear ownership negative controls, C11 header checks,
and unedited 14-driver QEMU execution on ARM Cortex-M4 and RISC-V FE310."""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import subprocess
import sys
import tempfile
import time

REPO_ROOT = Path(__file__).resolve().parents[3]
HAL = REPO_ROOT / "packages/hal"
DEVICE_RT = REPO_ROOT / "runtime/slime-rt-freestanding"

BOARDS = {
    "mps2-an386": ("thumbv7em-none-eabihf", ("-mcpu=cortex-m4",), 112, "qemu-system-arm"),
    "sifive_e": ("riscv32-unknown-none-elf", ("-march=rv32imac_zicsr", "-mabi=ilp32"), 64, "qemu-system-riscv32"),
}

SVDS = [
    ("mps2_an386/mps2_an386.svd", "arm-cortex-m", "mps2_an386/mps2_an386_regs.slime", "mps2_an386/mps2_an386_regs.h"),
    ("sifive_e/fe310.svd", "riscv32", "sifive_e/fe310_regs.slime", "sifive_e/fe310_regs.h"),
    ("esp32/esp32.svd", "xtensa-lx6", "esp32/esp32_regs.slime", "esp32/esp32_regs.h"),
    ("esp32s3/esp32s3.svd", "xtensa-lx7", "esp32s3/esp32s3_regs.slime", "esp32s3/esp32s3_regs.h"),
]


def oracle_values() -> list[int]:
    """Independent Python host oracle for all 14 drivers (0..13) + out-of-range sentinel (14)."""
    t1, t2, t3 = 27504, 26435, -1000
    p1, p2, p3, p4, p5, p6, p7, p8, p9 = 36477, -10685, 3024, 2855, 140, -7, 15500, -14600, 6000
    h1, h2, h3, h4, h5, h6 = 75, 360, 0, 300, 50, 30
    adc_p = (0x65 << 12) | (0x5A << 4) | (0xC0 >> 4)
    adc_t = (0x7E << 12) | (0xED << 4) | (0x00 >> 4)
    adc_h = (0x75 << 8) | 0x30
    var1 = (((adc_t >> 3) - (t1 << 1)) * t2) >> 11
    dt = (adc_t >> 4) - t1
    var2 = (((dt * dt) >> 12) * t3) >> 14
    t_fine = var1 + var2
    temp_cdeg = (t_fine * 5 + 128) >> 8
    pv1 = t_fine - 128000
    pv2 = pv1 * pv1 * p6 + ((pv1 * p5) << 17) + (p4 << 35)
    pv1 = ((pv1 * pv1 * p3) >> 8) + ((pv1 * p2) << 12)
    pv1 = (((1 << 47) + pv1) * p1) >> 33
    p = (((1048576 - adc_p) << 31) - pv2) * 3125 // pv1
    p = ((p + ((p9 * (p >> 13) * (p >> 13)) >> 25) + ((p8 * p) >> 19)) >> 8) + (p7 << 4)
    press_pa = p // 256
    vx = t_fine - 76800
    hp1 = (((adc_h << 14) - (h4 << 20) - (h5 * vx)) + 16384) >> 15
    hc = ((((((vx * h6) >> 10) * (((vx * h3) >> 11) + 32768)) >> 10) + 2097152) * h2 + 8192) >> 14
    vx = hp1 * hc
    vx = max(0, min(419430400, vx - (((((vx >> 15) * (vx >> 15)) >> 7) * h1) >> 4)))
    hum_mpct = ((vx >> 12) * 1000) >> 10
    raw_t, raw_h = 0x6666, 0x8000
    st = -4500 + (17500 * raw_t) // 65535
    sh = (10000 * raw_h) // 65535
    return [
        (temp_cdeg ^ press_pa ^ hum_mpct) & 0xFFFFFFFF,  # 0: BME280
        (temp_cdeg ^ press_pa) & 0xFFFFFFFF,             # 1: BMP280
        ((st << 16) | (sh & 0xFFFF)) & 0xFFFFFFFF,       # 2: SHT31
        ((4096 * 1000) // 16384 + 1000) + ((-4096 * 1000) // 16384 + 1000) * 2 + 1000,  # 3: MPU6050
        ((1000 * 61) // 1000 + 100) + ((-1000 * 61) // 1000 + 100) * 3 + (16384 * 61) // 1000,  # 4: LSM6DSO
        5000 + 300 + 1500,                               # 5: INA219
        (1000 * 576) // 10,                              # 6: VEML7700
        300,                                             # 7: VL53L0X
        8000 * 125,                                      # 8: ADS1115
        (400 * 100) // 16,                               # 9: DS18B20
        (4 << 24) | ((-67 + 200) << 8) | 0x5A,           # 10: SX1276
        (4 << 24) | (0x11 << 16) | (0x22 << 8) | 0x44,   # 11: nRF24L01+
        (3 << 8) | 0x10,                                 # 12: SSD1306 (init + win + data = 3 writes)
        ((5 + 5 + 16) << 8) | 16,                        # 13: ST7735 (5 init + 5 win + 16 px = 26 writes)
        0xFFFFFFFF,                                      # 14: invalid sentinel
    ]


def run_cmd(*args: str) -> str:
    return subprocess.check_output(args, text=True)


def check_no_trusted_in_drivers() -> None:
    forbidden = ("trusted = true", "@!trusted", 'extern "c"', "Ptr<", "MutPtr<")
    checked = [
        HAL / "core/slime.toml",
        HAL / "core/src/lib.slime",
        HAL / "drivers/slime.toml",
        HAL / "drivers/src/lib.slime",
        HAL / "sim/slime.toml",
        HAL / "sim/src/lib.slime",
    ]
    for _, _, regs_rel, _ in SVDS:
        checked.append(HAL / "boards" / regs_rel)
    for path in checked:
        lines = path.read_text().splitlines()
        text = "\n".join(
            line for line in lines
            if path.suffix != ".slime" or not line.lstrip().startswith("//")
        )
        for tok in forbidden:
            if tok in text:
                raise AssertionError(f"forbidden trust token `{tok}` found in {path}")


def check_svds_and_c_headers(bind_bin: str) -> None:
    for svd_rel, arch, slime_rel, hdr_rel in SVDS:
        svd_path = HAL / "boards" / svd_rel
        slime_path = HAL / "boards" / slime_rel
        hdr_path = HAL / "boards" / hdr_rel
        run_cmd(bind_bin, str(svd_path), "--arch", arch, "--emit-tests", "--verify-slime", str(slime_path), "--check-only")
        run_cmd("clang", "-std=c11", "-ffreestanding", "-Wall", "-Wextra", "-Werror", "-pedantic",
                "-fsyntax-only", "-x", "c", str(hdr_path))
    run_cmd("clang", "-std=c11", "-ffreestanding", "-Wall", "-Wextra", "-Werror", "-pedantic",
            "-fsyntax-only", "-x", "c", str(HAL / "mmio/slime_mmio.h"))
    # Negative control: Xtensa must reject 8-bit peripheral register with SVD010.
    with tempfile.NamedTemporaryFile("w", suffix=".svd", delete=False) as tf:
        tf.write(
            "<device><name>BadXt</name><addressUnitBits>8</addressUnitBits><width>32</width>"
            "<peripherals><peripheral><name>P</name><baseAddress>0x3FF40000</baseAddress>"
            "<registers><register><name>R8</name><addressOffset>0</addressOffset><size>8</size>"
            "</register></registers></peripheral></peripherals></device>"
        )
        bad_svd = Path(tf.name)
    try:
        res = subprocess.run([bind_bin, str(bad_svd), "--arch", "xtensa-lx6", "--check-only"],
                             capture_output=True, text=True)
        if res.returncode == 0 or "SVD010" not in (res.stderr + res.stdout):
            raise AssertionError(f"expected SVD010 rejection for Xtensa 8-bit reg, got: {res.returncode} {res.stderr}")
    finally:
        bad_svd.unlink(missing_ok=True)


def check_linear_pin_ownership_negative(slime_bin: str) -> None:
    src = (
        '@linear\nstruct Pin { id: u8 }\n'
        'fn release(take p: Pin) -> u8 { let Pin { id } = p\n id }\n'
        'pub fn bad_double_use() -> u8 {\n'
        '    let p = Pin { id: 1u8 }\n'
        '    let _a = release(take p)\n'
        '    release(take p)\n'
        '}\n'
    )
    with tempfile.NamedTemporaryFile("w", suffix=".slime", delete=False) as tf:
        tf.write(src)
        bad_path = Path(tf.name)
    try:
        res = subprocess.run([slime_bin, "check", str(bad_path)], capture_output=True, text=True)
        combined = res.stdout + res.stderr
        if res.returncode == 0 or "E0407" not in combined:
            raise AssertionError(f"expected E0407 double-move rejection, got rc={res.returncode}: {combined}")
    finally:
        bad_path.unlink(missing_ok=True)


def parse_su(obj: Path) -> dict[str, int]:
    result: dict[str, int] = {}
    for line in obj.with_suffix(".su").read_text().splitlines():
        path, size, kind = line.split("\t")
        name = path.rsplit(":", 1)[1]
        if kind != "static" or name in result:
            raise ValueError(f"unbounded or ambiguous stack frame for {name}: {kind}")
        result[name] = int(size)
    if not result:
        raise ValueError(f"missing stack records in {obj.with_suffix('.su')}")
    return result


def read_exact(stream, size: int) -> bytes:
    deadline = time.monotonic() + 10
    result = bytearray()
    with selectors.DefaultSelector() as sel:
        sel.register(stream, selectors.EVENT_READ)
        while len(result) < size:
            rem = deadline - time.monotonic()
            if rem <= 0 or not sel.select(rem):
                raise TimeoutError(f"UART stalled at {bytes(result)!r}")
            chunk = os.read(stream.fileno(), size - len(result))
            if not chunk:
                raise EOFError(f"UART closed at {bytes(result)!r}")
            result.extend(chunk)
    return bytes(result)


def build_and_run_board(slime_bin: str, board: str, work: Path, stack_bytes: int, expected: list[int]) -> dict:
    triple, cpu_flags, isr_bytes, qemu_bin = BOARDS[board]
    out_dir = work / board
    app_dir = out_dir / "program"
    out_dir.mkdir(parents=True, exist_ok=True)
    run_cmd(
        slime_bin, "build", "--target", "native", "--lib",
        "--target-triple", triple, "--release", "--opt", "size", "--emit-llvm",
        "--out", str(app_dir), str(HAL / "sim"),
    )
    ir, = app_dir.glob("*.ll")
    header = ir.with_suffix(".h").read_text()
    if not re.search(r"^uint32_t step\(uint32_t \w+, uint32_t \w+\);$", header, flags=re.MULTILINE):
        raise ValueError(f"unexpected step signature in {ir.with_suffix('.h')}")
    imports = set(run_cmd("llvm-nm", "--undefined-only", "--just-symbol-name", *[str(p) for p in app_dir.glob("*.o")]).split())
    allowed_imports = {
        "__slime_trap", "__aeabi_ldivmod", "__aeabi_memclr4", "__aeabi_read_tp",
        "__tls_get_addr", "__divdi3", "memcpy", "memset",
    }
    if imports - allowed_imports:
        raise ValueError(f"{board}: forbidden runtime imports: {sorted(imports - allowed_imports)}")

    startup = out_dir / "start.o"
    core = out_dir / "core.o"
    builtins = out_dir / "builtins.o"
    program = out_dir / "program.o"
    run_cmd("clang", "-target", triple, *cpu_flags, "-c", str(DEVICE_RT / f"{board}.S"), "-o", str(startup))
    run_cmd("clang", "-target", triple, *cpu_flags, "-Oz", "-ffreestanding", "-ffunction-sections",
            "-fstack-usage", "-c", str(DEVICE_RT / "core.ll"), "-o", str(core))
    run_cmd("clang", "-target", triple, *cpu_flags, "-Oz", "-ffreestanding", "-ffunction-sections",
            "-fno-builtin", "-fstack-usage", "-c", str(HAL / "tools/freestanding_builtins.c"), "-o", str(builtins))
    run_cmd("clang", "-target", triple, *cpu_flags, "-Oz", "-ffreestanding", "-ffunction-sections",
            "-fstack-usage", "-c", str(ir), "-o", str(program))

    extra_objs: list[str] = []
    extra_ld_args: list[str] = []
    if board == "sifive_e":
        # Provide a valid single-core bare-metal TLS base in `tp` for LLVM's
        # Local-Exec `@__slime_stack_bytes` guard (runtime/sifive_e.S leaves tp=0).
        tp_obj = out_dir / "sifive_e_tp.o"
        run_cmd("clang", "-target", triple, *cpu_flags, "-c", str(HAL / "tools/sifive_e_tp.S"), "-o", str(tp_obj))
        extra_objs.append(str(tp_obj))
        extra_ld_args.extend(["--wrap=boot"])

    core_frames = parse_su(core)
    builtin_frames = parse_su(builtins)
    app_frames = parse_su(program)
    bound = sum(core_frames.values()) + sum(builtin_frames.values()) + sum(app_frames.values()) + isr_bytes
    if bound > stack_bytes:
        raise ValueError(f"{board}: static stack bound {bound} > reservation {stack_bytes}")

    elf = out_dir / "device.elf"
    run_cmd(
        "ld.lld", "--no-undefined", "--gc-sections", "--no-relax",
        *extra_ld_args,
        f"--defsym=STACK_BYTES={stack_bytes}",
        "-T", str(DEVICE_RT / f"{board}.ld"), "-T", str(DEVICE_RT / "device.ld"),
        str(startup), *extra_objs, str(core), str(program), str(builtins), "-o", str(elf),
    )
    unresolved = run_cmd("llvm-nm", "--undefined-only", "--just-symbol-name", str(elf)).split()
    if unresolved:
        raise ValueError(f"{board}: unresolved symbols: {unresolved}")
    raw_bin = out_dir / "device.bin"
    run_cmd("llvm-objcopy", "-O", "binary", str(elf), str(raw_bin))

    # Execute in QEMU and verify all 14 drivers + invalid sentinel byte-for-byte.
    cmd = [qemu_bin, "-M", board, "-display", "none", "-serial", "stdio",
           "-monitor", "none", "-nic", "none", "-kernel", str(elf)]
    peak = missed = 0
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as vm:
        try:
            assert vm.stdin is not None and vm.stdout is not None
            if read_exact(vm.stdout, 1) != b">":
                raise ValueError(f"{board}: missing startup marker")
            for dev_id, want in enumerate(expected):
                vm.stdin.write(bytes([dev_id]))
                vm.stdin.flush()
                line = read_exact(vm.stdout, 27)
                if not re.fullmatch(rb"[0-9A-F]{8} [0-9A-F]{8} [0-9A-F]{8}\n", line):
                    raise ValueError(f"{board}: invalid UART line {line!r}")
                got, used, missed = [int(tok, 16) for tok in line.split()]
                if got != want:
                    raise ValueError(f"{board}: device {dev_id}: expected {want} (0x{want:08x}), got {got} (0x{got:08x})")
                if not 0 < used <= bound <= stack_bytes:
                    raise ValueError(f"{board}: invalid stack watermark {used} (bound={bound}, reserved={stack_bytes})")
                peak = max(peak, used)
        finally:
            vm.terminate()
            vm.wait(timeout=5)
    if missed:
        raise ValueError(f"{board}: missed {missed} timer deadlines")
    return {
        "board": board,
        "target": triple,
        "devices_checked": 14,
        "sentinel_checked": True,
        "samples": len(expected),
        "flash_bytes": raw_bin.stat().st_size,
        "stack_bound": bound,
        "stack_reserved": stack_bytes,
        "high_water": peak,
        "missed": missed,
        "requires": sorted(imports),
        "elf_sha256": hashlib.sha256(elf.read_bytes()).hexdigest(),
        "bin_sha256": hashlib.sha256(raw_bin.read_bytes()).hexdigest(),
    }


def main() -> int:
    slime_bin = os.environ.get("SLIME_BIN", "slime")
    bind_bin = os.environ.get("SLIME_BIND_BIN", "slime-bind-registers")
    stack_bytes = int(os.environ.get("HAL_STACK_BYTES", "4096"))
    expected = oracle_values()

    check_no_trusted_in_drivers()
    check_svds_and_c_headers(bind_bin)
    check_linear_pin_ownership_negative(slime_bin)

    drivers_sha = hashlib.sha256((HAL / "drivers/src/lib.slime").read_bytes()).hexdigest()
    results = []
    with tempfile.TemporaryDirectory(prefix="slime-k01-qemu-") as td:
        work = Path(td)
        for board in ("mps2-an386", "sifive_e"):
            results.append(build_and_run_board(slime_bin, board, work, stack_bytes, expected))
    print(json.dumps({
        "drivers_source_sha256": drivers_sha,
        "trusted_in_drivers": 0,
        "svd_drift_checks": len(SVDS),
        "xtensa_svd010_rejected": True,
        "linear_double_move_rejected": True,
        "boards": results,
    }, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
