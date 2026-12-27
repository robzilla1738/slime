"""Verify a native Shop double debit, a cosmetic repair and the durable repair."""
import argparse
from pathlib import Path
import sys
import tempfile

from native_matrix import verify

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
APP = ROOT / "apps/slime_shop"
sys.path.insert(0, str(ROOT / "bench/v007/shop_demo"))
import run_demo as demo


def run(slime, work):
    source = (APP / "server/main.slime").read_text()
    assert source.count(demo.RETRY_ORIG) == source.count(demo.COMMIT_ORIG) == 1
    broken_src = source.replace(demo.RETRY_ORIG, demo.BROKEN_BODY)
    cosmetic_src = source.replace(demo.RETRY_ORIG, demo.PATCH1_BODY).replace(
        demo.COMMIT_ORIG, demo.COMMIT_PATCH1)
    broken = demo._build_native_variant(slime, broken_src, work / "broken", "broken", True)
    archive = demo.step_2_capture_faulty_native(broken, APP / "record-native.toml", work)
    cosmetic = demo._build_native_variant(slime, cosmetic_src, work / "cosmetic", "cosmetic", True)
    good = demo._build_native_variant(slime, source, work / "good", "good", True)
    verify(slime, archive, HERE / "shop.contract", good,
           [(broken, "A_retry", 12000), (cosmetic, "A_retry", 12000)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    with tempfile.TemporaryDirectory(prefix="shop-case-") as tmp:
        run(parser.parse_args().slime.resolve(), Path(tmp))
