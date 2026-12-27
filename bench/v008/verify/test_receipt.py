"""Reject partial, mismatched and reordered selection evidence."""
import json
from pathlib import Path
import tempfile
import unittest

import receipt


class Evidence(unittest.TestCase):
    def test_editor_disk_evidence(self):
        disk = dict(count=12, renames=4, comparisons=11, failures=11, reused=19, diagnostics=1,
                    corpusSha256="9c7f869f3848879ae642b6b3a987e5cb5fe58b482329a05a23b90fbdaca93f3e")
        summary = dict(
            compilerSha256="binary", count=2, planted=1, realImporter=True,
            layout=dict(count=16, missing=2, webBuilds=7,
                        corpusSha256="3c0d5324141f821ec830566c3c9df63877805a3a47930902af6c42a632a75eba"),
            targetEvidence=dict(
                count=10, nativeBuilds=6, webBuilds=6, diffTargets=["native", "web"],
                corpusSha256="5c3e691d6aca839ce9cf285c4e43d4c1a8d93e92fe4a838de6c4b91a42bdbbde",
                observations=[["base", 10, 70], ["rename", 10, 70], ["native", 11, 70],
                              ["web", 10, 71], ["both", 12, 72], ["restored", 10, 70]]),
            embedded=dict(count=13, missing=1,
                          corpusSha256="2ecc8af81f083db04cc19852f6e2aeafdaa27368f780b648dab7ae03014ac0ee"),
            transitive=dict(count=16,
                            corpusSha256="47c49d99926cd9f84e8c07d58fe349cd4fb26ae9b038e6328ed7a591856ad7f3"),
            gpu=dict(count=4), allocations=dict(count=4, site="ColumnsNew", compilerAnalysis="static"),
        )
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "editor.log"

            def check(**extra):
                path.write_text("progress\n" + json.dumps({**summary, **extra}) + "\n")
                receipt.editor_coverage(path, 1, "binary")

            check(disk=disk)
            targets = summary["targetEvidence"]
            rows = targets["observations"]
            for invalid in (None, {}, dict(targets, nativeBuilds=5), dict(targets, corpusSha256="0"*64),
                            dict(targets, observations=rows[::-1]), dict(targets, observations=rows[:-1]),
                            dict(targets, observations=rows[:-1] + [["restored", 12, 70]]),
                            dict(targets, observations=rows[:-1] + [["restored", 10.0, 70]])):
                with self.assertRaisesRegex(ValueError, "target edit"):
                    check(disk=disk, targetEvidence=invalid)
            for invalid in (dict(count=2.0), dict(planted=True)):
                with self.assertRaisesRegex(ValueError, "adapter"):
                    check(disk=disk, **invalid)
            for invalid in (None, {}, dict(summary["layout"], missing=1),
                            dict(summary["layout"], count=16.0), dict(summary["layout"], webBuilds=6)):
                with self.assertRaisesRegex(ValueError, "layout edit"):
                    check(disk=disk, layout=invalid)
            with self.assertRaisesRegex(ValueError, "multi-file"):
                check()
            for field in disk:
                with self.subTest(field=field), self.assertRaisesRegex(ValueError, "multi-file"):
                    check(disk={**disk, field: "0"*64 if field == "corpusSha256" else disk[field]-1})
            for invalid in (None, [], dict(disk, diagnostics=True), dict(disk, failures=11.0),
                            dict(disk, extra=1), {k: v for k, v in disk.items() if k != "renames"}):
                with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, "multi-file"):
                    check(disk=invalid)

    def test_tls(self):
        lines = list(receipt.TLS_CHECKS)
        receipt.tls_coverage("\n".join(lines))
        for i in range(len(lines)):
            with self.subTest(i=i), self.assertRaisesRegex(ValueError, "TLS interop"):
                receipt.tls_coverage("\n".join(lines[:i] + lines[i+1:]))
        with self.assertRaisesRegex(ValueError, "TLS interop"):
            receipt.tls_coverage("\n".join(lines).replace("TLSv1_3", "TLSv1_2"))

    def test_history(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "selection.jsonl"
            rows = []
            inputs = [
                "f7b85dd192050bcdd5f52ad39507904c1388c357481daa99d335d3f3f446b1f3",
                "22d251cb7e4909ef76a609bbdb8687c220b10e74cc475e9a55dc7aef9af1d3d4",
                "b3d41f60d14afd947cfcb2adb73e0f430d59ca8063d2d85ed32e800bc5215fbe",
            ]
            for i, (kind, path_name, digest, failures) in enumerate([
                ("graph", "src/lib.slime",
                 "f08c4d898b7cfee4847b062f1d9d9d9243b88a5b04fa9bb6391c41fac48c6f76", []),
                ("transitive private edit", "src/lib.slime",
                 "df00b3e9614d76d62fb260ce9e555a5cd884e95be42400221a08dfd3aacaab8c", ["price 4"]),
                ("asset while failing", "policy.bin",
                 "df7e70e5021544f4834bbee64a9e3789febc4be81470df629cad6ddb03320a5c", ["input", "price 4"]),
            ]):
                observed = dict(fresh=failures, selected=failures, reused=["constant"] if i else [],
                                tests=["constant", "input"] + [f"price {j}" for j in range(9)])
                rows.append(dict(i=i, generation=i+1, kind=kind, path=path_name, hash=digest,
                                 failures=failures, observed=observed, inputs=inputs[i], revision=f"{i:064x}"))
            stats = dict(edits=2, matched=3, seed=8401, compiler="binary", restarts=0,
                         diagnostics=0, failures=3, executed=31, reused=2)

            def check(data):
                path.write_text("".join(json.dumps(item) + "\n" for item in data))
                receipt.history(path, 2, 8401, "binary")

            check(rows + [stats])
            # Preserve all totals while moving reuse to the cold baseline.
            cold = dict(rows[0], observed=dict(rows[0]["observed"], reused=["constant"]))
            executed = dict(rows[1], observed=dict(rows[1]["observed"], reused=[]))
            with self.assertRaises(ValueError):
                check([cold, executed, rows[2], stats])
            for edit in (dict(inputs=inputs[0]), dict(revision=rows[0]["revision"]),
                         dict(revision=""), dict(hash="a"*64), dict(i=True), dict(generation=1), dict(failures=[]),
                         dict(observed=dict(rows[1]["observed"], selected=[])),
                         dict(observed=dict(rows[1]["observed"], reused=["price 4"]))):
                with self.subTest(edit=edit), self.assertRaises(ValueError):
                    check([rows[0], dict(rows[1], **edit), rows[2], stats])
            for altered in (rows, rows[::-1] + [stats], rows + [stats, stats],
                            rows + [dict(stats, reused=1)], rows + [dict(stats, matched=2)], rows + [dict(stats, compiler="other")]):
                with self.assertRaises(ValueError):
                    check(altered)

    def test_history_reuse_and_restoration(self):
        from itertools import islice
        from selection_evidence import audit, edits

        rows = []
        generation = failures = executions = 0
        for i, (edit, tests) in enumerate(islice(edits(8401), 12)):
            generation = 1 if i == 5 else generation + 1
            failed = edit["failures"]
            if failed is None:
                observed = dict(fresh=["E0301"], selected=["E0301"])
            else:
                # The diagnostic did not publish a test plan, so the restored
                # graph at 8 may reuse a previously successful price.
                reused = ["price 4"] if i == 8 else ["constant"] if i else []
                observed = dict(fresh=failed, selected=failed, tests=sorted(tests), reused=reused)
                failures += len(failed)
                executions += len(tests) - len(reused)
            rows.append(dict(edit, i=i, generation=generation, observed=observed,
                             revision=f"{0 if i in (6, 8, 10) else i:064x}"))
        stats = dict(compiler="binary", seed=8401, edits=11, matched=12, restarts=1,
                     diagnostics=1, failures=failures, executed=executions, reused=10)

        def check(records):
            audit(iter(records + [stats]), 11, 8401, "binary")

        check(rows)
        # Keep the total reuse count unchanged. Restoring an asset, a
        # dependency or a private edit must rerun its previous failures.
        for i, name in [(5, "input"), (6, "price 1"), (10, "price 4"), (11, "price 0")]:
            bad = rows.copy()
            bad[i] = dict(rows[i], observed=dict(rows[i]["observed"], reused=[name]))
            with self.subTest(edit=i), self.assertRaisesRegex(ValueError, f"edit {i}"):
                check(bad)
        for i in (6, 7, 8, 10):
            bad = rows.copy()
            bad[i] = dict(rows[i], revision=rows[1]["revision"] if i == 7 else "e"*64)
            with self.subTest(edit=i), self.assertRaisesRegex(ValueError, f"edit {i}"):
                check(bad)

    @staticmethod
    def heap(service, source, ids):
        return dict(schema=f"slime-{service}-heap/1", compiler_sha256="fixture",
                    source_sha256=receipt.digest(receipt.ROOT / source),
                    baseline=[dict(request_id=rid, allocations=5, allocated_bytes=100,
                                   live_start_bytes=8, live_end_bytes=32, peak_live_bytes=60,
                                   peak_new_live_bytes=52, new_live_end_bytes=24)
                              for rid in ids])

    def test_dispatch_heap(self):
        data = self.heap("dispatch", "apps/dispatch/server/dispatch.slime",
                         ["reserve", "rival", "retry", "cancel", "repeat", "probe_invalid"])
        data["additional_copy"] = [dict(r, allocations=6, allocated_bytes=269,
                                          live_end_bytes=201, peak_live_bytes=201,
                                          peak_new_live_bytes=193, new_live_end_bytes=193)
                                   for r in data["baseline"]]
        data["http_copies"] = {"ceiling": 175}
        for label, n in (("baseline", 1), ("repeated", 2)):
            data["http_copies"][label] = dict(
                scope="native_process_http_parse_owned_fields_request_start_through_response_sent",
                complete=True, gap=None,
                requests=[dict(request_id=r["request_id"], operations=13*n, bytes=size*n)
                          for r, size in zip(data["baseline"], (175, 173, 173, 115, 115, 115), strict=True)])
        verify = receipt.heap_evidence.dispatch
        verify(data, "fixture")
        altered = data["http_copies"]["repeated"]["requests"][0]
        for key, value in (("bytes", 349), ("operations", 13), ("request_id", "retry")):
            original = altered[key]
            altered[key] = value
            with self.assertRaises(ValueError):
                verify(data, "fixture")
            altered[key] = original
        with self.assertRaises(ValueError):
            verify(data, "other")
        for change in (dict(allocated_bytes=268), dict(allocations=True),
                       dict(peak_new_live_bytes=192), dict(new_live_end_bytes=None),
                       dict(live_end_bytes=202), dict(request_id="cancel")):
            row = dict(data["additional_copy"][0], **change)
            with self.assertRaises(ValueError):
                verify(dict(data, additional_copy=[row, *data["additional_copy"][1:]]), "fixture")

    def test_shop_heap(self):
        data = self.heap("shop", "apps/slime_shop/server/main.slime",
                         ["A", "B", "A_retry", "probe_invalid"])
        data["limits"] = dict(allocations=5, allocated_bytes=100, peak_live_bytes=60,
                              peak_new_live_bytes=52, new_live_end_bytes=24)
        data["controls"] = {}
        for rid, transient, held, allocs, total, end, peak in (
            ("A_retry", 8191, range(11, 34), 29, 8797, 538, 8223),
            ("probe_invalid", 4093, range(37, 54), 23, 4958, 797, 4125),
        ):
            rows = [r.copy() for r in data["baseline"]]
            next(r for r in rows if r["request_id"] == rid).update(
                allocations=allocs, allocated_bytes=total, live_end_bytes=end, peak_live_bytes=peak,
                peak_new_live_bytes=peak - 8, new_live_end_bytes=end - 8)
            data["controls"][rid] = dict(transient_bytes=transient, held_lengths=list(held),
                                          verified_rows=rows)
        verify = receipt.heap_evidence.shop
        verify(data, "fixture")
        for change in (dict(controls={}), dict(limits={}), dict(source_sha256="stale")):
            with self.assertRaises(ValueError):
                verify(dict(data, **change), "fixture")
        for i in (0, 2):
            row = data["controls"]["A_retry"]["verified_rows"][i]
            for key in ("peak_live_bytes", "peak_new_live_bytes", "new_live_end_bytes"):
                row[key] -= 1
                with self.assertRaises(ValueError):
                    verify(data, "fixture")
                row[key] += 1

    def test_w5_startup(self):
        writer = ["main", "worker", "db_open", "db_ready", "writer_ready"]
        ready = [*writer, "listen", "listening"]
        body = dict(req_id="A", total_cents="7", decisions=[1])
        success = dict(exit=0, status=200, steps=ready, receipt=body)
        results = dict(
            config=dict(exit=1, stdout="", steps=["main"], events=[{"event": "config_send_failed"}]),
            missing=dict(exit=1, stdout="", steps=["main"], events=[{"error": "missing_db_arg"}]),
            ready=dict(exit=1, stdout="", steps=writer, events=[{"event": "writer_not_ready"}]),
            occupied=dict(exit=1, stdout="", steps=ready[:-1], events=[{"event": "listen_failed"}]),
            initial=success, restart=success,
        )
        receipt.handoff_results(results)
        for key, change in (
            ("config", dict(exit=0, stdout="1\n")),
            ("missing", dict(events=[])),
            ("ready", dict(steps=ready)),
            ("occupied", dict(exit=True)),
            ("initial", dict(steps=ready[::-1])),
            ("restart", dict(receipt=dict(body, total_cents="14"))),
        ):
            with self.subTest(case=key), self.assertRaises(ValueError):
                receipt.handoff_results({**results, key: dict(results[key], **change)})
        with self.assertRaises(ValueError):
            receipt.handoff_results({key: row for key, row in results.items() if key != "config"})

    def test_content_and_duplicate_fields(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            file = folder / "facts.json"
            file.write_text('{"compiler":1}')
            before = receipt.manifests(folder)
            file.write_text('{"compiler":2,"compiler":1}')
            self.assertNotEqual(before, receipt.manifests(folder))
            with self.assertRaises(ValueError):
                receipt.read(file)


if __name__ == "__main__":
    unittest.main()
