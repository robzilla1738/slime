"""Exercise ordered Slime observations against staged application revisions."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def stage_shop(path):
    shop = ROOT / "apps/slime_shop"
    for package in (".", "catalog", "payments"):
        target = path / package
        target.mkdir()
        shutil.copy(shop / package / "slime.toml", target)
        shutil.copytree(shop / package / "src", target / "src")
    with (path / "src/lib.slime").open("a") as file:
        file.write("\n" + (HERE / "shop_adapter.slime").read_text())


def change(path, original, replacement):
    source = path.read_text()
    assert source.count(original) == 1, path
    path.write_text(source.replace(original, replacement))


def main():
    if not __debug__:
        raise RuntimeError("validation requires Python assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("slime", type=Path)
    args = parser.parse_args()
    cli = args.slime.resolve()
    out = Path(tempfile.mkdtemp(dir=cli.parent, prefix="diff-"))
    print(f"Retained inputs and reports in {out}")

    def compare(label, before, after, case, verdict, code, *extra):
        cmd = [cli, "diff", before, after, "--case", case, "--json", *extra]
        run = subprocess.run(cmd, capture_output=True, text=True)
        assert run.returncode == code, (cmd, run.stderr, run.stdout)
        report = json.loads(run.stdout)
        assert report["verdict"] == verdict, report
        (out / f"{label}.json").write_text(json.dumps(report, indent=2) + "\n")
        print(label, verdict, report["first_difference"] or report["missing"] or "")
        return report

    def offline(label, before, after, case, test_name, assertions):
        test = out / f"{label}.slime"
        result = compare(label, before, after, case, "needs_review", 1,
                         "--keep-baseline", test)
        assert result["verified_test"] == str(test)
        source = test.read_text()
        assert source.count("    assert ") == assertions
        for revision, status in [(before, 0), (after, 1)]:
            # A fresh package or file has no case file, replay token or cache.
            target = out / f"{label}-{status}"
            if revision.is_dir():
                shutil.copytree(revision, target)
                entry = target / "src/lib.slime"
            else:
                target = entry = target.with_suffix(".slime")
                shutil.copy(revision, target)
            with entry.open("a") as f:
                f.write("\n" + source)
            for backend in ("vm", "jit"):
                run = subprocess.run([cli, "test", target, "--offline", "--no-record",
                                      "--filter", test_name, "--backend", backend, "--json"],
                                     capture_output=True, text=True)
                assert run.returncode == status, (run.stderr, run.stdout)
                verdict = json.loads(run.stdout)
                assert verdict["failed"] == status and len(verdict["tests"]) == 1, verdict
                assert verdict["tests"][0]["name"] == test_name
        return source

    base, duplicate, price = (out / name for name in ("base", "duplicate", "price"))
    for revision in (base, duplicate, price):
        stage_shop(revision)
    change(duplicate / "src/lib.slime", "self.receipts.get(req_id)", "self.receipts.get(0u64)")
    change(price / "catalog/src/lib.slime", "1500u64", "1600u64")
    compare("identity", base, base, HERE / "shop.case", "equivalent_observations", 0)
    doubled = compare("retry", base, duplicate, HERE / "shop.case", "needs_review", 1)
    first = doubled["first_difference"]
    assert first["step"] == "retry_A" and first["projection"] == "state.shop.ledger_cents"
    assert (first["before"], first["after"]) == ("u64:7500", "u64:12000")
    # The extra requests fail stock validation and must not change the ledger.
    # Preserve both amounts. Removing B still double-bills A at a different total.
    noisy = out / "history.case"
    small = out / "reduced.case"
    lines = (HERE / "shop.case").read_text().splitlines()
    history = lines[:3]
    for group, purchase in enumerate(lines[3:]):
        history.extend(f"step noise_{i} diff_buy u64:{100+i} u32:999999"
                       for i in range(group * 64, (group + 1) * 64))
        history.append(purchase)
    history.append("step later diff_buy u64:900 u32:1")
    noisy.write_text("\n".join(history) + "\n")
    full = compare("history", base, duplicate, noisy, "needs_review", 1, "--reduce", small)
    assert full["steps_compared"] == 196
    assert full["reduction"]["prefix_steps"] == 195
    assert full["reduction"]["retained_steps"] == 3
    assert full["reduction"]["search_complete"]
    assert small.read_text().splitlines() == lines
    exact = compare("reduced", base, duplicate, small, "needs_review", 1)
    assert exact["first_review"] == first
    shop_test = offline("shop_test", base, duplicate, small, "baseline shop_retry", 15)
    assert "ledger_cents == 7500" in shop_test and "item.stock == 5" in shop_test
    # A candidate can return the right status and amount without charging or
    # updating stock. The generated regression must still catch the omission.
    fake = out / "always_success"
    stage_shop(fake)
    change(fake / "src/lib.slime", "book.checkout(id, catalog_sku(), qty, false)",
           "HttpOutcome { status: 200u16, amount_cents: qty.to_u64() * price_cents(), cancelled: false }")
    fake_report = compare("fake_success", base, fake, small, "needs_review", 1)
    assert fake_report["first_review"]["step"] == "buy_A"
    assert fake_report["first_review"]["projection"] == "state.shop.ledger_cents"
    assert fake_report["first_review"]["after"] == "u64:0"
    with (fake / "src/lib.slime").open("a") as f:
        f.write("\n" + shop_test)
    for backend in ("vm", "jit"):
        run = subprocess.run([cli, "test", fake, "--offline", "--no-record", "--json",
                              "--filter", "baseline shop_retry", "--backend", backend],
                             capture_output=True, text=True)
        assert run.returncode == 1 and json.loads(run.stdout)["failed"] == 1, run
    planned = compare("price", base, price, HERE / "price.case", "intended_change", 0)
    assert planned["differences"] == 6 and planned["first_review"] is None
    compare("unapproved_price", base, price, HERE / "shop.case", "needs_review", 1)

    studio = ROOT / "apps/slime_studio/core/src/main.slime"
    candidate = out / "studio.slime"
    shutil.copy(studio, candidate)
    change(candidate, "kind + 1u32) & 3u32", "kind + 2u32) & 3u32")
    prefix = out / "cycle.case"
    cycle = compare("studio", studio, candidate, HERE / "studio.case", "needs_review", 1,
                    "--prefix", prefix)
    assert cycle["last_compared_step_equal"] and cycle["steps_compared"] == 2
    assert cycle["first_difference"]["projection"] == "state.nodes.0.kind"
    reduced = compare("prefix", studio, candidate, prefix, "needs_review", 1)
    assert reduced["first_difference"] == cycle["first_difference"]
    assert reduced["steps_compared"] == 1
    offline("studio_test", studio, candidate, HERE / "studio.case", "baseline studio_selection", 4)
    clock = HERE / "provider.slime"
    incomplete = out / "incomplete.case"
    missing = compare("clock", clock, clock, HERE / "provider.case", "missing_coverage", 4,
                      "--reduce", incomplete)
    assert missing["reduction"] is None and not incomplete.exists()
    assert "Clock" in missing["missing"] and missing["steps_compared"] == 0


if __name__ == "__main__":
    main()
