"""Recheck local 0.0.8 evidence. This command cannot authorize a release."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import platform
import subprocess
import sys

BENCH = Path(__file__).resolve().parents[1]
ROOT = BENCH.parents[1]
BINARY = ROOT / 'target/release/slime'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), 'duplicate evidence key')
    return obj


def decode(data):
    return json.loads(data, object_pairs_hook=unique)


def digest(path):
    h = sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            h.update(block)
    return h.hexdigest()


def identity():
    def git(*args):
        return subprocess.check_output(['git', *args], text=True, cwd=ROOT).strip()

    require(not git('status', '--porcelain'), 'dirty tree')
    return dict(revision=git('rev-parse', 'HEAD'), compiler=digest(BINARY), host=platform.platform())


def invoke(*args):
    result = subprocess.run(args, stdout=subprocess.PIPE, text=True, cwd=ROOT)
    require(result.returncode in (0, 1), f'verifier exited {result.returncode}')
    return result.returncode, result.stdout


def checked(code, passed, **details):
    require(passed is True or passed is False, 'invalid verdict')
    require(code == int(not passed), 'verifier exit contradicts report')
    return dict(status='pass' if passed else 'fail', **details)


def qualification(path, current):
    start = decode((path / 'start.json').read_bytes())['inputs']
    require(start['mode'] in ('smoke', 'full'), 'unknown receipt mode')
    require(start['dirty'] is False and all(start[k] == v for k, v in current.items()),
            'different compiler, host or revision')
    code, output = invoke(sys.executable, '-B', BENCH / 'verify/receipt.py', 'verify',
                          start['mode'], BINARY, path)
    proof = digest(path / 'receipt.json')
    require(code == 0 and output.strip().endswith(f"Local evidence checked {start['mode']} {proof}"),
            'receipt verification failed')
    return dict(status='pass' if start['mode'] == 'full' else 'incomplete',
                mode=start['mode'], receipt=proof)


def recording(path, current):
    code, raw = invoke(sys.executable, '-B', BENCH / 'cases/record_matrix.py', 'verify', path)
    report = decode(raw)
    inputs = report['inputs']
    require((inputs['revision'], inputs['compiler'], inputs['platform']) ==
            (current['revision'], current['compiler'], current['host']), 'different recording inputs')
    rows = report['rows']
    require(len(rows) == 8 and {(r['service'], r['clients']) for r in rows} ==
            {(app, n) for app in ('w5', 'shop') for n in (1, 4, 16, 32)}, 'incomplete ladder')
    calibration = None
    if 'controls' in report:
        calibration = report['controls']['p99_110']
        require(type(calibration['passed']) is bool, 'invalid calibration')
    within = all(r['passed'] is True for r in rows)
    require(report['passed'] is (within and (calibration is None or calibration['passed'])),
            'inconsistent matrix verdict')
    filename = 'matrix.json' if calibration is None else 'calibrated.json'
    result = checked(code, report['passed'], matrix=digest(path / filename), calibration=calibration,
                     w5_binary_sha256=report['audits']['w5']['binary_sha256'],
                     misses=[[r['service'], r['clients']] for r in rows if not r['passed']])
    if within and calibration is None:
        result['status'] = 'incomplete'
    return result


def growth(path, current, matrix, hashes):
    code, raw = invoke(sys.executable, '-B', BENCH / 'cases/record_growth.py', '--verify',
                       '--default', matrix / 'w5-default/main', '--record', matrix / 'w5-record/main',
                       '--out', path)
    report = decode(raw)
    require(report['smoke'] is False and report['pairs'] == 5 and report['orders'] == 2000
            and report['platform'] == current['host'], 'incomplete or different growth inputs')
    require(report['binary_sha256'] == hashes, 'growth and recording W5 binaries differ')
    summary = report['summary']
    passed = summary['median_growth_latency_ratio'] <= 1.10 and summary['median_full_rps_ratio'] >= .90
    require(report['passed'] is summary['passed'] is passed, 'inconsistent growth verdict')
    return checked(code, passed, report=digest(path / 'report.json'), w5_binary_sha256=hashes,
                   latency_ratio=summary['median_growth_latency_ratio'],
                   saturated_rps_ratio=summary['median_full_rps_ratio'])


def editor(path, current):
    revision = path / 'revision'
    require(revision.read_text().splitlines() == [current['revision']], 'dirty or different editor revision')
    files = [path / name for name in ('watch.jsonl', 'saves.jsonl')]
    code, raw = invoke('node', BENCH / 'editor/sustained.mjs', BINARY, *files)
    report = decode(raw)
    require(report['compiler'] == current['compiler'], 'different editor compiler')
    runtime = subprocess.check_output(['node', '-p', 'process.platform + "/" + process.arch'], text=True)
    require(report['platform'] + '/' + report['arch'] == runtime.strip(), 'different editor platform')
    within = {name: report[name]['withinBudget'] for name in ('test', 'save')}
    require(all(type(v) is bool for v in within.values()), 'invalid editor verdict')
    return checked(code, all(within.values()), within=within, files={p.name: digest(p) for p in files})


def resources(path, current):
    report = decode((path / 'report.json').read_bytes())
    require(report['dirty'] is False and report['revision'] == current['revision']
            and report['compiler_sha256'] == current['compiler'] and report['platform'] == current['host'],
            'different resource inputs')
    code, raw = invoke(sys.executable, '-B', BENCH / 'resources/audit.py', path)
    if code:
        require(decode(raw) == report['summary'] and report['verdict'] == 'FAIL',
                'invalid resource failure')
    else:
        require(raw.startswith('PASS artifact ledger') and report['verdict'] == 'PASS',
                'missing resource confirmation')
    return checked(code, report['verdict'] == 'PASS', report=digest(path / 'report.json'),
                   failures=report['summary']['failures'])


CHECKS = dict(qualification=qualification, recording=recording, growth=growth,
              editor=editor, resources=resources)


def review(paths):
    current = identity()
    results = {}
    for name, check in CHECKS.items():
        path = paths.get(name)
        if path is None:
            results[name] = dict(status='missing')
            continue
        try:
            if name == 'growth':
                hashes = results['recording'].get('w5_binary_sha256')
                if hashes is None:
                    results[name] = dict(status='incomplete', detail='requires verified recording binaries')
                    continue
                results[name] = check(path.resolve(), current, paths['recording'].resolve(), hashes)
            else:
                results[name] = check(path.resolve(), current)
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as exc:
            results[name] = dict(status='invalid', detail=str(exc))
    require(current == identity(), 'candidate changed during review')
    states = {r['status'] for r in results.values()}
    code = 2 if 'invalid' in states else 1 if 'fail' in states else 0 if states == {'pass'} else 4
    return code, dict(scope='Local compiler, services, recording, growth, saturation, F100 and Dispatch resources',
                      inputs=current, checks=results, release_authorized=False)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for key in CHECKS:
        parser.add_argument('--' + key, type=Path)
    try:
        code, report = review(vars(parser.parse_args()))
        print(json.dumps(report, allow_nan=False, indent=2))
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        print(f'Invalid review: {exc}', file=sys.stderr)
        sys.exit(2)
    sys.exit(code)
