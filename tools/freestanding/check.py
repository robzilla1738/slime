"""Compare an already-built set of board images with byte-level host oracles."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import subprocess
import time

from build import BOARDS

QEMU = {"mps2-an386": "qemu-system-arm", "sifive_e": "qemu-system-riscv32"}


def vectors():
    # Cross both LED transitions. Ticks are supplied by the device timer.
    yield "blink", None, [(n % 50) * 2 + (n // 50) % 2 for n in range(1, 102)]
    serial = b"@AZ[\x60az{\x00\x80\xff"
    yield "serial", serial, list(serial.upper())
    sensor = bytes([255, 255, 255, 32, 0, 0, 0, 170, 128, 1])
    readings = []
    previous = 0
    for sample in sensor:
        previous = int(0.75 * previous + 0.25 * sample + 0.5)
        readings.append(previous)
    yield "sensor", sensor, readings
    # Leading noise, valid frame, damaged frame, successful resynchronization.
    yield "radio", bytes.fromhex("00 a5 05 7e 7b a5 17 23 ff a5 00 a5 a5"), [
        0, 0x01000000, 0x02000500, 0x0300057E, 0x0400057E,
        0x01000000, 0x02001700, 0x03001723, 0x05000000,
        0x01000000, 0x02000000, 0x030000A5, 0x040000A5,
    ]


def read_exact(stream, size):
    deadline = time.monotonic() + 5
    result = bytearray()
    with selectors.DefaultSelector() as selector:
        selector.register(stream, selectors.EVENT_READ)
        while len(result) < size:
            if not selector.select(max(0, deadline - time.monotonic())):
                raise TimeoutError(f"UART stalled at {result!r}")
            block = os.read(stream.fileno(), size - len(result))
            if not block:
                raise EOFError(f"UART closed at {result!r}")
            result.extend(block)
    return bytes(result)


def exercise(board, folder, name, payload, expected):
    report = json.loads((folder / "device.json").read_text())
    image = folder / "device.elf"
    digest = hashlib.sha256(image.read_bytes()).hexdigest()
    if digest != report["sha256"][image.name] or report["board"] != board:
        raise ValueError("firmware and report do not match")
    command = [QEMU[board], "-M", board, "-display", "none", "-serial", "stdio",
               "-monitor", "none", "-nic", "none", "-kernel", image]
    peak = missed = 0
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as vm:
        try:
            if read_exact(vm.stdout, 1) != b">":
                raise ValueError("missing board startup marker")
            for i, want in enumerate(expected):
                if payload is not None:
                    vm.stdin.write(payload[i:i+1])
                    vm.stdin.flush()
                line = read_exact(vm.stdout, 27)
                if not re.fullmatch(rb"[0-9A-F]{8} [0-9A-F]{8} [0-9A-F]{8}\n", line):
                    raise ValueError(f"invalid output: {line!r}")
                value, used, missed = [int(word, 16) for word in line.split()]
                if value != want:
                    raise ValueError(f"{board} {name} step {i}: expected {want}, got {value}")
                if not 0 < used <= report["stack_bound"] <= report["stack_reserved"]:
                    raise ValueError(f"invalid stack measurement {used}")
                peak = max(peak, used)
        finally:
            vm.terminate()
            vm.wait(timeout=5)
    print(json.dumps(dict(board=board, app=name, sha256=digest, samples=len(expected),
                          high_water=peak, missed=missed, flash_bytes=report["flash_bytes"])))
    if missed:
        raise ValueError(f"{board} {name} missed {missed} sample deadlines")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("images", type=Path)
    args = parser.parse_args()
    for target in BOARDS:
        for app, samples, outputs in vectors():
            exercise(target, args.images / target / app, app, samples, outputs)
