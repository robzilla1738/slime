#!/usr/bin/env python3
"""Independent blind adversarial test for Y06 Parquet Zstd / DATA_PAGE_V2 / bool dict.

Written BEFORE reading author tests or diffs in helium2-prov-pkgs.

Usage:
    python3 -B packages/dataframe/tests/test_rev_alpha_blind_y06.py <dataframe_cli>
"""
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile

import pyarrow as pa
import pyarrow.parquet as pq


def run_cli(cli: Path, cwd: Path, args: list[str]) -> subprocess.CompletedProcess:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run([str(cli), *args], cwd=str(cwd), env=env, capture_output=True)


def parse_tsv(path: Path) -> tuple[list[str], list[list[str]]]:
    lines = path.read_text().splitlines()
    assert lines, "empty TSV"
    header = lines[0].split("\t")
    rows = [ln.split("\t") for ln in lines[1:]]
    return header, rows


def test_zstd_v2_and_booldict(cli: Path, root: Path):
    rng = random.Random(42)
    n = 1500
    # Mix repetitive strings (RLE/Huffman/FSE), random ASCII (Literal/Raw/Compressed),
    # negative i64 values, floats, booleans (all-true/mixed/NULL), and nullable rows.
    words = ["alpha", "beta", "gamma", "delta", "epsilon"]
    cats = [words[i % 5] if i % 7 else f"u_{rng.getrandbits(20):05x}" for i in range(n)]
    nums = [None if i % 11 == 0 else (-1000000 + i * 1337) for i in range(n)]
    flags = [None if i % 13 == 0 else (i % 3 == 0) for i in range(n)]
    vals = [None if i % 17 == 0 else float(i) * 0.25 - 10.5 for i in range(n)]

    table = pa.table({
        "cat": pa.array(cats, type=pa.string()),
        "num": pa.array(nums, type=pa.int64()),
        "flag": pa.array(flags, type=pa.bool_()),
        "val": pa.array(vals, type=pa.float64()),
    })

    # 1. Zstd + DATA_PAGE_V2 + dictionary encoding (small page size forces multiple pages!)
    p1 = root / "v2_zstd_multi.parquet"
    pq.write_table(
        table, p1,
        compression="zstd",
        data_page_version="2.0",
        data_page_size=2048,
        use_dictionary=True,
    )
    out1 = root / "out1.tsv"
    r1 = run_cli(cli, root, ["parquet-read-any", p1.name, out1.name])
    assert r1.returncode == 0, (r1.returncode, r1.stderr.decode())
    hdr, rows = parse_tsv(out1)
    assert hdr == ["cat", "num", "flag", "val"], hdr
    assert len(rows) == n, len(rows)
    for i in (0, 1, 7, 11, 13, 17, 777, 1499):
        c_got, n_got, f_got, v_got = rows[i]
        assert c_got == cats[i], (i, c_got, cats[i])
        if nums[i] is None:
            assert n_got in ("", "NULL", "null"), (i, n_got)
        else:
            assert int(n_got) == nums[i], (i, n_got, nums[i])
        if flags[i] is None:
            assert f_got in ("", "NULL", "null"), (i, f_got)
        else:
            assert f_got.lower() == ("true" if flags[i] else "false"), (i, f_got, flags[i])
    print("PASS: Zstd + DATA_PAGE_V2 + multi-page dict/nullable/negative-i64 exact")

    # 2. Pure repetitive bool + string Zstd RLE blocks (all-true + single false, exercises RLE/treeless)
    t_rle = pa.table({
        "k": pa.array(["same"] * 2048, type=pa.string()),
        "b": pa.array([True] * 1024 + [False] * 1024, type=pa.bool_()),
        "x": pa.array([-999] * 2048, type=pa.int64()),
    })
    p2 = root / "v2_zstd_rle.parquet"
    pq.write_table(t_rle, p2, compression="zstd", data_page_version="2.0", use_dictionary=True)
    out2 = root / "out2.tsv"
    r2 = run_cli(cli, root, ["parquet-read-any", p2.name, out2.name])
    assert r2.returncode == 0, (r2.returncode, r2.stderr.decode())
    _, rows2 = parse_tsv(out2)
    assert len(rows2) == 2048
    assert rows2[0][1].lower() == "true" and rows2[1023][1].lower() == "true"
    assert rows2[1024][1].lower() == "false" and rows2[2047][1].lower() == "false"
    assert rows2[500][2] == "-999"
    print("PASS: Zstd RLE / treeless / boolean V2 exact")

    # 3. High-entropy incompressible bytes inside Zstd (forces Raw_Block path!)
    rng2 = random.Random(999)
    hi = [f"{rng2.getrandbits(64):016x}" for _ in range(300)]
    t_raw = pa.table({"h": pa.array(hi, type=pa.string())})
    p3 = root / "v1_zstd_raw.parquet"
    pq.write_table(t_raw, p3, compression="zstd", data_page_version="1.0", use_dictionary=False)
    out3 = root / "out3.tsv"
    r3 = run_cli(cli, root, ["parquet-read-any", p3.name, out3.name])
    assert r3.returncode == 0, (r3.returncode, r3.stderr.decode())
    _, rows3 = parse_tsv(out3)
    assert [row[0] for row in rows3] == hi
    print("PASS: Zstd Raw_Block high-entropy exact")

    # 4. Corrupt Zstd frame inside Parquet MUST fail closed (never return garbage!)
    raw = bytearray(p2.read_bytes())
    # Flip a byte inside the Zstd frame magic (0x28 0xB5 0x2F 0xFD) payload / checksum
    idx = raw.find(b"\x28\xb5\x2f\xfd")
    assert idx > 0, "expected Zstd magic inside parquet"
    # Corrupt byte near end of Zstd block payload (before next magic or footer)
    raw[idx + 10] ^= 0xFF
    bad_p = root / "corrupt_zstd.parquet"
    bad_p.write_bytes(raw)
    rb = run_cli(cli, root, ["parquet-read-any", bad_p.name, (root / "bad.tsv").name])
    assert rb.returncode != 0, "corrupt Zstd payload MUST fail closed!"
    print("PASS: corrupt Zstd payload rejected fail-closed")

    # 5. Truncated Zstd frame / bad magic byte inside Parquet MUST fail closed
    raw2 = bytearray(p2.read_bytes())
    raw2[idx + 2] ^= 0x01
    bad_m = root / "bad_magic.parquet"
    bad_m.write_bytes(raw2)
    rm = run_cli(cli, root, ["parquet-read-any", bad_m.name, (root / "badm.tsv").name])
    assert rm.returncode != 0, "corrupt Zstd magic MUST fail closed!"
    print("PASS: corrupt Zstd magic rejected fail-closed")


if __name__ == "__main__":
    cli_path = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        test_zstd_v2_and_booldict(cli_path, Path(tmp))
    print("ALL BLIND Y06 TESTS PASSED")
