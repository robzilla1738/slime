"""Blind adversarial review tests for K03 (kernel_core, linux_mod, and QEMU OS)."""
from __future__ import annotations

import os
import re
import socket
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

KERNEL_DIR = Path(__file__).resolve().parents[1]
REPO_ROOT = KERNEL_DIR.parents[1]
SLIME_BIN = Path(
    os.environ.get(
        "SLIME_BIN",
        str(REPO_ROOT / ".slime-local" / "targets" / "review-cedar" / "release" / "slime"),
    )
)

C_HARNESS = r"""
#include <assert.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "slime_kmod.c"

uint32_t sk_sv32_pte_make(uint32_t pa, uint32_t flags);
int32_t  sk_sv32_validate_leaf(uint32_t va, uint32_t pa, uint32_t flags);
uint32_t sk_sv32_satp(uint32_t root_table_pa);
uint32_t sk_sched_next(uint32_t current, uint32_t ready_mask);
int32_t  sk_syscall_validate(uint32_t num, uint32_t from_user);
uint32_t sk_eth_classify(uint32_t frame_len, uint8_t etype_hi, uint8_t etype_lo);
int32_t  sk_ipv4_header_valid(uint8_t ver_ihl, uint32_t total_len, uint32_t avail_len);
uint32_t sk_http_route_bytes(uint8_t b0, uint8_t b1, uint8_t b2, uint8_t b3, uint8_t b4, uint8_t b5);

int main(void) {
    /* 1. Sv32 checks */
    assert(sk_sv32_validate_leaf(0x80000000U, 0x80000000U, 2U | 4U | 8U) == SK_ERR_WX_VIOLATION);
    assert(sk_sv32_validate_leaf(0x80000000U, 0x80000000U, 4U) == SK_ERR_INVALID_ARG);
    assert(sk_sv32_validate_leaf(0x80000001U, 0x80000000U, 2U) == SK_ERR_UNALIGNED);
    assert(sk_sv32_validate_leaf(0x80000000U, 0x80000004U, 2U) == SK_ERR_UNALIGNED);
    assert(sk_sv32_validate_leaf(0x80000000U, 0x80000000U, 0U) == SK_ERR_INVALID_ARG);
    assert(sk_sv32_pte_make(0x80000000U, 4U | 8U) == 0U);
    assert(sk_sv32_pte_make(0x80000000U, 4U) == 0U);
    assert(sk_sv32_pte_make(0x80000010U, 2U) == 0U);
    assert(sk_sv32_satp(0x80001001U) == 0U);
    assert((sk_sv32_satp(0x80001000U) & 0x80000000U) != 0U);

    /* 2. DMA validation & transitions */
    assert(sk_dma_validate_range(0x1000U, 64U, 512U, 0U) == SK_ERR_INVALID_ARG);
    assert(sk_dma_validate_range(0x1000U, 64U, 512U, 3U) == SK_ERR_INVALID_ARG);
    assert(sk_dma_validate_range(0x1000U, 0U, 512U, 16U) == SK_ERR_OOB);
    assert(sk_dma_validate_range(0x1000U, 513U, 512U, 16U) == SK_ERR_OOB);
    assert(sk_dma_validate_range(0x1008U, 64U, 512U, 16U) == SK_ERR_UNALIGNED);
    assert(sk_dma_validate_range(0xFFFFF000U, 0x1000U, 0x2000U, 16U) == SK_ERR_OOB);
    assert(sk_dma_next_epoch(0xFFFFFFFFU) == 1U);

    /* 3. Scheduler, syscall privilege, L2/L3 classifiers */
    assert(sk_sched_next(0U, 0U) == 8U);
    assert(sk_sched_next(0U, 0x100U) == 8U);
    assert(sk_sched_next(99U, 0x0AU) == 1U);
    assert(sk_sched_next(1U, 0x0AU) == 3U);
    assert(sk_sched_next(3U, 0x0AU) == 1U);
    assert(sk_syscall_validate(99U, 1U) == SK_ERR_PRIV_DENIED);
    assert(sk_syscall_validate(99U, 0U) == SK_ERR_OK);
    assert(sk_syscall_validate(777U, 1U) == SK_ERR_INVALID_ARG);
    assert(sk_eth_classify(13U, 0x08U, 0x00U) == 0U);
    assert(sk_eth_classify(1515U, 0x08U, 0x00U) == 0U);
    assert(sk_ipv4_header_valid(0x65U, 20U, 20U) == SK_ERR_INVALID_ARG);
    assert(sk_ipv4_header_valid(0x44U, 20U, 20U) == SK_ERR_INVALID_ARG);
    assert(sk_ipv4_header_valid(0x45U, 16U, 20U) == SK_ERR_INVALID_ARG);
    assert(sk_ipv4_header_valid(0x45U, 40U, 20U) == SK_ERR_OOB);

    /* 4. kmod ring wraparound, tamper detection, and DMA reset recovery */
    struct slime_kmod_state st;
    slime_kmod_state_init(&st);
    uint8_t payload[16] = {'s','l','i','m','e','-','k','0','3','-','c','h','e','c','k','!'};
    uint8_t out[256];
    uint32_t fnv = 0;

    assert(slime_kmod_push_locked(&st, payload, 0U) == -EINVAL);
    assert(slime_kmod_push_locked(&st, payload, 257U) == -EINVAL);
    assert(slime_kmod_pop_locked(&st, out, sizeof(out), &fnv) == -EAGAIN);

    for (uint32_t i = 0; i < SLIME_KMOD_RING_CAP; ++i) {
        payload[0] = (uint8_t)i;
        assert(slime_kmod_push_locked(&st, payload, 16U) == 16);
    }
    assert(slime_kmod_push_locked(&st, payload, 16U) == -ENOSPC);
    assert(st.drops == 1U);

    /* Corrupt head slot and verify FNV integrity rejection (-EIO). */
    st.ring[st.head].data[0] ^= 0xFFU;
    assert(slime_kmod_pop_locked(&st, out, sizeof(out), &fnv) == -EIO);
    st.ring[st.head].data[0] ^= 0xFFU;

    /* Wraparound 1,000 push/pop cycles */
    for (uint32_t i = 0; i < 1000U; ++i) {
        int n = slime_kmod_pop_locked(&st, out, sizeof(out), &fnv);
        assert(n == 16);
        assert(out[0] == (uint8_t)(i & 0xFFU));
        payload[0] = (uint8_t)((i + SLIME_KMOD_RING_CAP) & 0xFFU);
        assert(slime_kmod_push_locked(&st, payload, 16U) == 16);
    }

    /* DMA transitions */
    assert(slime_kmod_dma_submit_locked(&st, 0U) == -EINVAL);
    assert(slime_kmod_dma_submit_locked(&st, 64U) == 0);
    assert(slime_kmod_dma_submit_locked(&st, 64U) == -EBUSY);
    uint32_t old_seq = st.dma_seq;
    assert(slime_kmod_dma_reclaim_locked(&st, old_seq) == -EBUSY);
    assert(slime_kmod_dma_complete_locked(&st, old_seq + 1U) == -ESTALE);
    slime_kmod_reset_recover_locked(&st);
    assert(st.dma_recoveries == 1U);
    assert(st.dma_epoch == 2U);
    assert(slime_kmod_dma_complete_locked(&st, old_seq) == -ESTALE);
    struct slime_kmod_stats stats;
    slime_kmod_get_stats_locked(&st, &stats);
    assert(stats.dma_recoveries == 1U && stats.dma_epoch == 2U);

    /* 4b. Verify 64-bit ioctl truncation guard and peek/drop-head non-destructive read */
    assert(slime_kmod_dma_ioctl_locked(&st, SLIME_KMOD_IOCTL_DMA_SUBMIT, 0x100000040UL) == -EINVAL);
    assert(slime_kmod_dma_ioctl_locked(&st, SLIME_KMOD_IOCTL_DMA_SUBMIT, 64UL) == 0);
    assert(slime_kmod_dma_ioctl_locked(&st, SLIME_KMOD_IOCTL_DMA_COMPLETE, 0x100000000UL | (unsigned long)stats.dma_epoch) == -EINVAL);
    assert(slime_kmod_dma_ioctl_locked(&st, SLIME_KMOD_IOCTL_DMA_COMPLETE, (unsigned long)stats.dma_epoch) == 0);
    assert(slime_kmod_dma_ioctl_locked(&st, SLIME_KMOD_IOCTL_DMA_RECLAIM, 0x100000000UL | (unsigned long)stats.dma_epoch) == -EINVAL);
    assert(slime_kmod_dma_ioctl_locked(&st, SLIME_KMOD_IOCTL_DMA_RECLAIM, (unsigned long)stats.dma_epoch) == 0);

    payload[0] = 0xABU;
    assert(slime_kmod_push_locked(&st, payload, 16U) == 16);
    uint32_t fnv_peek = 0U;
    assert(slime_kmod_peek_locked(&st, out, sizeof(out), &fnv_peek) == 16);
    assert(out[0] == 0xABU && st.count == 1U);
    slime_kmod_drop_head_locked(&st);
    assert(st.count == 0U);

    /* 5. Control HTTP checks */
    assert(sk_http_route_bytes('G', 'E', 'T', ' ', '/', ' ') == 200U);
    assert(sk_http_route_bytes('G', 'E', 'T', ' ', '/', 'x') == 404U);
    assert(sk_http_route_bytes('B', 'A', 'D', 'R', 'E', 'Q') == 400U);

    puts("C_ADVERSARIAL_OK");
    return 0;
}
"""


def _fnv1a32(data: bytes) -> int:
    h = 0x811C9DC5
    for b in data:
        h ^= b
        h = (h * 0x01000193) & 0xFFFFFFFF
    return h


def _http_get(port: int, raw_req: bytes) -> bytes:
    with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
        sock.settimeout(5)
        sock.sendall(raw_req)
        chunks = []
        while True:
            try:
                buf = sock.recv(4096)
            except socket.timeout:
                break
            if not buf:
                break
            chunks.append(buf)
        return b"".join(chunks)


def _find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


class TestK03ReviewMapleAdversarial(unittest.TestCase):
    def test_kernel_core_purity_no_trusted_or_raw_ptrs(self) -> None:
        src = (KERNEL_DIR / "core" / "src" / "lib.slime").read_text(encoding="utf-8")
        # Strip line comments and test blocks before scanning library source.
        lib_part = src.split("\ntest ", 1)[0]
        code = "\n".join(line.split("//", 1)[0] for line in lib_part.splitlines())
        for banned in (r"\btrusted\b", r'extern\s+"c"', r"\bPtr<", r"\bMutPtr<"):
            self.assertIsNone(re.search(banned, code), f"banned token {banned} found in kernel_core")

    def test_core_abi_and_kmod_asan_ubsan(self) -> None:
        self.assertTrue(SLIME_BIN.is_file(), f"missing slime binary: {SLIME_BIN}")
        with tempfile.TemporaryDirectory(prefix="k03-maple-") as td:
            out = Path(td)
            core_out = out / "core"
            st = subprocess.run(
                [
                    str(SLIME_BIN),
                    "build",
                    "--target",
                    "native",
                    "--lib",
                    "--release",
                    "--opt",
                    "size",
                    "--out",
                    str(core_out),
                    str(KERNEL_DIR / "core"),
                ],
                capture_output=True,
                text=True,
                timeout=120,
            )
            self.assertEqual(st.returncode, 0, st.stdout + st.stderr)
            harness_c = out / "adv_harness.c"
            harness_c.write_text(C_HARNESS, encoding="utf-8")
            exe = out / "adv_harness"
            comp = subprocess.run(
                [
                    "clang",
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-pedantic",
                    "-O1",
                    "-fsanitize=address,undefined",
                    f"-I{KERNEL_DIR / 'linux_mod'}",
                    str(harness_c),
                    str(core_out / "libkernel_core.a"),
                    "-o",
                    str(exe),
                ],
                capture_output=True,
                text=True,
                timeout=60,
            )
            self.assertEqual(comp.returncode, 0, comp.stdout + comp.stderr)
            run = subprocess.run([str(exe)], capture_output=True, text=True, timeout=60)
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            self.assertIn("C_ADVERSARIAL_OK", run.stdout)

    def test_kmod_rejects_64bit_ioctl_arg_truncation(self) -> None:
        kmod = (KERNEL_DIR / "linux_mod" / "slime_kmod.c").read_text(encoding="utf-8")
        # On 64-bit Linux, casting `unsigned long arg` directly to `(uint32_t)arg`
        # silently truncates `0x100000001UL` to `1U`.
        self.assertIn("arg > (unsigned long)UINT32_MAX", kmod)
        self.assertIn("slime_kmod_dma_ioctl_locked(g_slime_state, cmd, arg)", kmod)

    def test_os_virtio_net_rx_descriptor_bounds_checked(self) -> None:
        kernel_c = (KERNEL_DIR / "os" / "kernel.c").read_text(encoding="utf-8")
        rx_loop = kernel_c.split("if (g_net_rx_q.used_idx != g_rx_used)", 1)[1]
        self.assertIn("id < QSZ", rx_loop, "virtio-net RX loop indexes g_net_rx_bufs[id] without checking id < QSZ")
        self.assertIn("2048", rx_loop, "virtio-net RX loop passes used_ring len without bounding to buffer size 2048")

    def test_qemu_http_route_exactness_malformed_400_and_disk_persistence(self) -> None:
        self.assertTrue(SLIME_BIN.is_file(), f"missing slime binary: {SLIME_BIN}")
        os_dir = KERNEL_DIR / "os"
        with tempfile.TemporaryDirectory(prefix="k03-qemu-maple-") as td:
            out = Path(td)
            core_rv = out / "core_rv32"
            triple = "riscv32-unknown-none-elf"
            cpu = ["-march=rv32imac_zicsr", "-mabi=ilp32"]
            st = subprocess.run(
                [
                    str(SLIME_BIN),
                    "build",
                    "--target",
                    "native",
                    "--lib",
                    "--target-triple",
                    triple,
                    "--release",
                    "--opt",
                    "size",
                    "--emit-llvm",
                    "--out",
                    str(core_rv),
                    str(KERNEL_DIR / "core"),
                ],
                capture_output=True,
                text=True,
                timeout=120,
            )
            self.assertEqual(st.returncode, 0, st.stdout + st.stderr)
            (ir,) = core_rv.glob("*.ll")
            core_o = out / "core.o"
            c_ir = subprocess.run(
                ["clang", "-target", triple, *cpu, "-Oz", "-ffreestanding", "-ffunction-sections", "-c", str(ir), "-o", str(core_o)],
                capture_output=True,
                text=True,
                timeout=60,
            )
            self.assertEqual(c_ir.returncode, 0, c_ir.stdout + c_ir.stderr)
            objs = [str(core_o)]
            for src, obj in (
                (os_dir / "boot.S", out / "boot.o"),
                (os_dir / "builtins.c", out / "builtins.o"),
                (os_dir / "kernel.c", out / "kernel.o"),
            ):
                cmd = ["clang", "-target", triple, *cpu, "-ffreestanding", "-fno-builtin", "-fno-stack-protector", "-Oz"]
                if src.suffix == ".c":
                    cmd.extend(["-std=c11", "-Wall", "-Wextra", "-Werror", f"-I{os_dir}"])
                cmd.extend(["-c", str(src), "-o", str(obj)])
                res = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                objs.append(str(obj))

            elf = out / "k03.elf"
            ld = subprocess.run(
                ["ld.lld", "--no-undefined", "--gc-sections", "--no-relax", "-T", str(os_dir / "linker.ld"), *objs, "-o", str(elf)],
                capture_output=True,
                text=True,
                timeout=60,
            )
            self.assertEqual(ld.returncode, 0, ld.stdout + ld.stderr)

            disk = out / "disk.img"
            disk.write_bytes(b"\x00" * (64 * 512))
            port = _find_free_port()
            proc = subprocess.Popen(
                [
                    "qemu-system-riscv32",
                    "-M", "virt",
                    "-m", "64M",
                    "-bios", "none",
                    "-nographic",
                    "-global", "virtio-mmio.force-legacy=false",
                    "-kernel", str(elf),
                    "-drive", f"file={disk},format=raw,if=none,id=hd0",
                    "-device", "virtio-blk-device,drive=hd0",
                    "-netdev", f"user,id=net0,hostfwd=tcp:127.0.0.1:{port}-:80",
                    "-device", "virtio-net-device,netdev=net0",
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
            )
            try:
                # Wait briefly for READY on port
                deadline = time.time() + 10.0
                r_root = b""
                while time.time() < deadline:
                    try:
                        r_root = _http_get(port, b"GET / HTTP/1.1\r\nHost: k03\r\n\r\n")
                        if b"Slime K03 Kernel" in r_root:
                            break
                    except OSError:
                        time.sleep(0.1)
                self.assertIn(b"HTTP/1.1 200 OK", r_root)
                self.assertIn(b"Slime K03 Kernel", r_root)

                r_health = _http_get(port, b"GET /health HTTP/1.1\r\nHost: k03\r\n\r\n")
                self.assertIn(b'{"ok":true}', r_health)

                r_hack = _http_get(port, b"GET /hack HTTP/1.1\r\nHost: k03\r\n\r\n")
                r_bad = _http_get(port, b"BADREQ\r\n\r\n")
                self.assertIn(
                    b"HTTP/1.1 400 Bad Request",
                    r_bad,
                    f"malformed HTTP returned wrong status instead of 400: {r_bad!r}",
                )
                self.assertIn(
                    b"HTTP/1.1 404 Not Found",
                    r_hack,
                    f"GET /hack spoofed /health route: {r_hack!r}",
                )
            finally:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
                if proc.stdout is not None:
                    proc.stdout.close()

            # Verify persisted disk sectors 1 and 2 on host.
            raw_disk = disk.read_bytes()
            sec1 = raw_disk[512:1024]
            sec2 = raw_disk[1024:1536]
            exp1 = _fnv1a32(bytes((i * 7 + 0x53) & 0xFF for i in range(512)))
            exp2 = _fnv1a32(bytes((i * 13 + 0xA9) & 0xFF for i in range(512)))
            self.assertEqual(_fnv1a32(sec1), exp1)
            self.assertEqual(_fnv1a32(sec2), exp2)


if __name__ == "__main__":
    unittest.main()
