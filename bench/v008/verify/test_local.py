"""Offline controls for the cross-check of local receipts and timing gates."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import local


class Local(unittest.TestCase):
    current = dict(revision='a'*40, compiler='1'*64, host='test')
    hashes = dict(default='d'*64, record='b'*64)

    def test_verified_miss_and_bad_inputs(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp)
            (path / 'matrix.json').write_text('{}')
            report = dict(inputs=dict(revision=self.current['revision'], compiler=self.current['compiler'],
                                      platform='test'), audits=dict(w5=dict(binary_sha256=self.hashes)),
                          passed=False, rows=[
                dict(service=s, clients=n, passed=n != 4)
                for s in ('w5', 'shop') for n in (1, 4, 16, 32)])

            def verify(code):
                with patch.object(local, 'invoke', return_value=(code, json.dumps(report))):
                    return local.recording(path, self.current)

            self.assertEqual(verify(1)['misses'], [['w5', 4], ['shop', 4]])
            with self.assertRaisesRegex(ValueError, 'contradicts'):
                verify(0)
            report['inputs']['platform'] = 'other'
            with self.assertRaisesRegex(ValueError, 'different'):
                verify(1)
            report['inputs']['platform'] = 'test'
            for cell in report['rows']:
                cell['passed'] = True
            report['passed'] = True
            self.assertEqual(verify(0)['status'], 'incomplete')
            (path / 'calibrated.json').write_text('{}')
            report['controls'] = dict(p99_110=dict(passed=False))
            with self.assertRaisesRegex(ValueError, 'inconsistent'):
                verify(0)
            report['passed'] = False
            self.assertEqual(verify(1)['status'], 'fail')
            report['controls']['p99_110']['passed'] = report['passed'] = True
            self.assertEqual(verify(0)['status'], 'pass')
            report['rows'][0] = report['rows'][2]
            with self.assertRaisesRegex(ValueError, 'incomplete'):
                verify(1)

    def test_growth_required_and_bound_to_verified_matrix(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp)
            paths = dict.fromkeys(('qualification', 'recording', 'resources', 'editor'), path)
            checks = {name: lambda *_: dict(status='pass') for name in paths}
            checks['recording'] = lambda *_: dict(status='pass', w5_binary_sha256=self.hashes)
            summary = dict(passed=True, median_growth_latency_ratio=1.10, median_full_rps_ratio=.90)
            report = dict(platform='test', binary_sha256=self.hashes, pairs=5, orders=2000,
                          smoke=False, passed=True, summary=summary)

            def review(rc):
                raw = json.dumps(report)
                (path / 'report.json').write_text(raw)
                with patch.object(local, 'identity', return_value=self.current), \
                     patch.dict(local.CHECKS, checks), \
                     patch.object(local, 'invoke', return_value=(rc, raw)):
                    code, result = local.review(paths)
                    return code, result['checks']['growth']['status']

            self.assertEqual(review(0), (4, 'missing'))
            paths['growth'] = path
            self.assertEqual(review(0), (0, 'pass'))
            report['binary_sha256'] = dict(self.hashes, record='c'*64)
            self.assertEqual(review(0), (2, 'invalid'))
            report['binary_sha256'] = self.hashes
            report['smoke'] = True
            self.assertEqual(review(0), (2, 'invalid'))
            report['smoke'] = False
            for key, value in [('median_growth_latency_ratio', 1.10001), ('median_full_rps_ratio', .89999)]:
                previous = report['summary'][key]
                report['summary'][key] = value
                self.assertEqual(review(0), (2, 'invalid'))
                report['passed'] = report['summary']['passed'] = False
                self.assertEqual(review(1), (1, 'fail'))
                self.assertEqual(review(0), (2, 'invalid'))
                report['summary'][key] = previous
                report['passed'] = report['summary']['passed'] = True
            paths.pop('recording')
            self.assertEqual(review(0), (4, 'incomplete'))

    def test_smoke_is_not_full(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp)
            start = dict(inputs=dict(self.current, dirty=False, mode='smoke'))
            (path / 'start.json').write_text(json.dumps(start))
            receipt = path / 'receipt.json'
            receipt.write_text('{}')
            message = 'Local evidence checked smoke ' + local.digest(receipt)
            with patch.object(local, 'invoke', return_value=(0, message)):
                self.assertEqual(local.qualification(path, self.current)['status'], 'incomplete')
                receipt.write_text('changed')
                with self.assertRaisesRegex(ValueError, 'verification'):
                    local.qualification(path, self.current)

    def test_local_scope_and_precedence(self):
        checks = dict(first=lambda *_: dict(status='pass'), other=lambda *_: dict(status='pass'))
        paths = dict.fromkeys(checks, Path('.'))
        with patch.object(local, 'identity', return_value=self.current), patch.object(local, 'CHECKS', checks):
            code, report = local.review(paths)
            self.assertEqual(code, 0)
            self.assertFalse(report['release_authorized'])
            paths['first'] = None
            self.assertEqual(local.review(paths)[0], 4)
            checks['other'] = lambda *_: dict(status='fail')
            self.assertEqual(local.review(paths)[0], 1)
            paths['first'] = Path('.')
            checks['first'] = lambda *_: local.decode('{"count":1,"count":2}')
            self.assertEqual(local.review(paths)[0], 2)
            with patch.object(local, 'identity', side_effect=[self.current, {}]):
                with self.assertRaisesRegex(ValueError, 'changed'):
                    local.review(paths)


if __name__ == '__main__':
    unittest.main()
