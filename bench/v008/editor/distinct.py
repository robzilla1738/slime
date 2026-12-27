"""Exercise an uninterrupted editor, check watcher and LSP against cold checks."""
import argparse
from contextlib import closing, contextmanager
from hashlib import sha256
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import re
from subprocess import PIPE, Popen, TimeoutExpired, check_output, run
from tempfile import TemporaryDirectory
from threading import Timer
from time import monotonic_ns

from context_history import session
from context_test import package

ROOT = Path(__file__).resolve().parents[3]
EDITOR = ROOT / 'apps/slime_editor/server.mjs'
SEED = 0x81008


def digest(text):
    return sha256(text.encode()).hexdigest()


def edits(count):
    """Every tenth change restores the original logic under a new source revision."""
    seed = SEED
    fee = 1
    kinds = ('revert', 'comment', 'private', 'rename', 'signature', 'generated',
             'broken', 'repair', 'signature', 'private')
    for i in range(count + 1):
        seed = (1664525 * seed + 1013904223) & 0xffffffff
        kind = kinds[i % 10]
        name = 'quote' if 3 <= i % 10 <= 7 else 'rate'
        call = 'missing' if kind == 'broken' else name
        extra = 4 <= i % 10 <= 8
        param = ', y: u64' if extra else ''
        value = 'x + y' if extra else 'x'
        if kind == 'revert':
            fee = 1
        elif kind == 'private':
            fee = 2 + (fee + seed) % 997
        if kind == 'generated':
            offset = seed % 101 + 1
        elif kind in ('revert', 'signature'):
            offset = 0
        code = (f'// revision {i:05d}\n'
                f'fn {name}(x: u64{param}) -> u64 {{ {value} + {fee}u64 }}\n')
        for n in range(12):
            arg = n + offset
            args = f'{arg}u64' + (', 2u64' if extra else '')
            callee = call if n == 0 else name
            code += f'pub fn bill{n}() -> u64 {{ {callee}({args}) }}\n'
        yield i, kind, code


@contextmanager
def child(args, cwd):
    with Popen(args, cwd=cwd, stdout=PIPE) as proc:
        deadline = Timer(1800, proc.kill)
        deadline.start()
        try:
            yield proc
            assert proc.poll() is None, 'child exited early'
        finally:
            deadline.cancel()
            if proc.poll() is None:
                proc.terminate()
            try:
                proc.wait(timeout=10)
            except TimeoutExpired:
                proc.kill()
                raise


def post(conn, route, **data):
    conn.request('POST', route, json.dumps(data), {
        'Origin': f'http://127.0.0.1:{conn.port}', 'Content-Type': 'application/json'})
    response = conn.getresponse()
    body = json.loads(response.read())
    assert response.status == 200, body
    return body


def sample(roles):
    table = check_output(['ps', '-axo', 'pid=,ppid=,rss='], timeout=10).splitlines()
    rows = [tuple(map(int, row.split())) for row in table]
    assert not any(parent in roles.values() for _, parent, _ in rows), 'unexpected child'
    snapshots = {}
    for role, pid in roles.items():
        (rss,) = [size for p, _, size in rows if p == pid]
        assert rss > 0
        snapshots[role] = dict(pid=pid, rssKiB=rss)
        if os.uname().sysname == 'Linux':
            status = Path(f'/proc/{pid}/status').read_text()
            snapshots[role]['highWaterKiB'] = int(re.search(r'VmHWM:\s+(\d+) kB', status)[1])
    return snapshots


def cold_check(binary, code):
    with TemporaryDirectory() as scratch:
        path = Path(scratch) / 'rates'
        package(path, 'rates', code)
        result = run([binary, 'check', '.', '--offline', '--json'], cwd=path,
                     env={**os.environ, 'SLIME_CACHE_DIR': scratch + '/cache'},
                     stdout=PIPE, timeout=15)
        answer = json.loads(result.stdout)
        if result.returncode == 0:
            assert answer == dict(ok=True, package='rates', packages=1) or (
                answer == dict(ok=True, package='rates', packages=1, diagnostics=[]))
            return []
        assert result.returncode == 1 and isinstance(answer, list) and answer, result
        return answer


def validate(i, kind, code, uri, event, published, cold):
    assert event['generation'] == i + 1
    assert event['diagnostics'] == cold, (event, cold)
    assert published['uri'] == uri and published['version'] == i + 1, published
    diagnostics = published['diagnostics']
    if kind == 'broken':
        assert event['event'] == 'error' and len(cold) == 1
        error, = cold
        assert error['code'] == 'E0211' and error['severity'] == 'error'
        span = error['primary_span']
        start = code.index('missing')
        assert (span['start_byte'], span['end_byte']) == (start, start + 7)
        assert len(diagnostics) == 1, diagnostics
        diag, = diagnostics
        assert diag['code'] == error['code'] and diag['message'] == error['message']
        assert diag['severity'] == 1
        col = code.splitlines()[2].index('missing')
        assert diag['range'] == dict(start=dict(line=2, character=col),
                                     end=dict(line=2, character=col + 7))
        revision = event['observed_revision']
    else:
        assert event['event'] == 'check' and event['ok'] is True and not cold and not diagnostics
        assert event['package'] == 'rates' and event['packages'] == 1
        revision = event['revision']
    assert re.fullmatch('[0-9a-f]{64}', revision)
    return revision


def history(binary, path, count, out):
    publications = []
    with child(['node', EDITOR, path], path) as editor, \
         child([binary, 'check', '.', '--watch', '--offline', '--json'], path) as watcher, \
         session(binary, 'lsp', publications, timeout=1800) as (lsp, pid), \
         closing(connect(editor)) as conn:
        roles = dict(editor=editor.pid, watcher=watcher.pid, lsp=pid)
        file = path / 'lib.slime'
        uri = file.as_uri()
        index = post(conn, '/project')['paths'].index(file.name)
        version = post(conn, '/open', id=index)['version']
        lsp('initialize', dict(rootUri=path.as_uri(), capabilities={}), 0)
        lsp('initialized', {})
        revisions = set()
        for i, kind, code in edits(count):
            start = monotonic_ns()
            if i:
                version = post(conn, '/save', id=index, version=version, text=code)['version']
            http = monotonic_ns()
            event = json.loads(watcher.stdout.readline())
            saved = monotonic_ns()
            assert version == digest(code) and file.read_text() == code
            document = dict(uri=uri, version=i+1)
            opened = monotonic_ns()
            if not i:
                lsp('textDocument/didOpen', dict(textDocument=dict(document, languageId='slime', text=code)))
            else:
                lsp('textDocument/didChange', dict(textDocument=document, contentChanges=[dict(text=code)]))
            lsp('textDocument/documentSymbol', dict(textDocument=dict(uri=uri)), i+1)
            done = monotonic_ns()
            publication, = publications
            publications.clear()
            cold = cold_check(binary, code)
            revision = validate(i, kind, code, uri, event, publication, cold)
            assert revision not in revisions, (i, revision)
            revisions.add(revision)
            row = dict(i=i, kind=kind, source=version, event=event, publication=publication, cold=cold,
                       saveNs=saved-start, httpNs=http-start, lspNs=done-opened)
            if i % 100 == 0:
                row['processes'] = sample(roles)
            print(json.dumps(row), file=out, flush=True)


def connect(editor):
    assert editor.stdout.readline().decode().startswith('Slime editor')
    address = editor.stdout.readline().decode().strip()
    port = re.fullmatch(r'http://127\.0\.0\.1:(\d+)/', address)
    assert port, address
    return HTTPConnection('127.0.0.1', int(port[1]), timeout=15)


def inputs(binary, count):
    import context_history
    return dict(compiler=sha256(binary.read_bytes()).hexdigest(),
                editor=sha256(EDITOR.read_bytes()).hexdigest(),
                driver=sha256(Path(__file__).read_bytes()).hexdigest(),
                session=sha256(Path(context_history.__file__).read_bytes()).hexdigest(),
                host=os.uname().sysname, arch=os.uname().machine, changes=count, seed=SEED)


def unique(pairs):
    data = dict(pairs)
    assert len(data) == len(pairs), 'duplicate evidence field'
    return data


def timing(values, limit=None):
    values = sorted(values)
    n = len(values)
    result = dict(count=n, maxNs=values[-1])
    for p in (50, 95, 99):
        if p < 99 or n >= 1000:
            result[f'p{p}Ns'] = values[(n*p + 99)//100 - 1]
    if limit:
        result.update(limitMs=limit, over=sum(x > limit*1_000_000 for x in values),
                      withinP95=result['p95Ns'] <= limit*1_000_000)
    return result


def memory(values):
    assert len(values) == 100
    early = sorted(values[:10])[5]
    late = sorted(values[-10:])[5]
    return dict(earlyKiB=early, lateKiB=late, growth=late/early-1, peakKiB=max(values))


def audit(binary, log, count):
    with log.open() as stream:
        header = json.loads(next(stream), object_pairs_hook=unique)
        assert header == inputs(binary, count), 'compiler, driver, profile or host changed'
        rows = [json.loads(line, object_pairs_hook=unique) for line in stream]
    assert len(rows) == count + 1
    uri = rows[0]['publication']['uri']
    assert uri.startswith('file:///') and uri.endswith('/rates/lib.slime')
    revisions = set()
    identities = {}
    roles = ('editor', 'watcher', 'lsp')
    samples = []
    saves = {}
    planted = 0
    for row, (i, kind, code) in zip(rows, edits(count), strict=True):
        assert type(row['i']) is int and row['i'] == i and row['kind'] == kind
        assert row['source'] == digest(code)
        revision = validate(i, kind, code, uri, row['event'], row['publication'], row['cold'])
        assert revision not in revisions, (i, revision)
        revisions.add(revision)
        assert all(type(row[k]) is int and row[k] > 0 for k in ('saveNs', 'httpNs', 'lspNs'))
        assert row['httpNs'] <= row['saveNs']
        if i:
            saves.setdefault(kind, []).append(row['saveNs'])
            planted += kind == 'broken'
        assert ('processes' in row) == (i % 100 == 0)
        if i % 100 == 0:
            snap = row['processes']
            assert set(snap) == set(roles)
            for role, stats in snap.items():
                pid = stats['pid']
                assert type(pid) is int and pid > 0 and identities.setdefault(role, pid) == pid
                assert type(stats['rssKiB']) is int and stats['rssKiB'] > 0
                if header['host'] == 'Linux':
                    assert type(stats['highWaterKiB']) is int and stats['highWaterKiB'] > 0
            assert len(set(identities.values())) == len(roles)
            if i:
                samples.append(snap)
    assert planted == count // 10
    limits = dict(comment=20, private=30, signature=150)
    summary = dict(header=header, planted=planted, samples=len(samples),
                   saves={k: timing(v, limits.get(k)) for k, v in saves.items()},
                   lsp=timing([row['lspNs'] for row in rows[1:]]),
                   slowest=sorted(rows[1:], key=lambda r: -r['saveNs'])[:5])
    if count == 10000:
        rss = {role: memory([s[role]['rssKiB'] for s in samples]) for role in roles}
        if header['host'] == 'Linux':
            for role in roles:
                rss[role]['highWaterKiB'] = max(s[role]['highWaterKiB'] for s in samples)
        rss['combined'] = memory([sum(s[r]['rssKiB'] for r in roles) for s in samples])
        summary['memory'] = rss
    return summary


def controls(binary, log, count):
    data = log.read_text().splitlines()

    def reject(lines):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / 'bad.jsonl'
            path.write_text('\n'.join(lines) + '\n')
            try:
                audit(binary, path, count)
            except AssertionError:
                return
            raise AssertionError('invalid history accepted')

    reject(data[:-1])
    for index, path, change in (
        (0, ('compiler',), 'wrong'),
        (2, ('event', 'generation'), 3),
        (7, ('publication', 'diagnostics'), []),
        (7, ('cold',), []),
        (8, ('publication', 'version'), 7),
        (9, ('event', 'revision'), json.loads(data[2])['event']['revision']),
        (101, ('processes', 'editor', 'pid'), 0),
        (101, ('processes', 'watcher', 'rssKiB'), 0),
    ):
        altered = data.copy()
        obj = part = json.loads(altered[index])
        for key in path[:-1]:
            part = part[key]
        part[path[-1]] = change
        altered[index] = json.dumps(obj)
        reject(altered)


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('history requires Python assertions')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('log', type=Path)
    parser.add_argument('--smoke', action='store_true')
    parser.add_argument('--verify', action='store_true')
    args = parser.parse_args()
    binary = args.binary.resolve()
    count = 100 if args.smoke else 10000
    if not args.verify:
        with TemporaryDirectory() as tmp, args.log.open('x') as log:
            print(json.dumps(inputs(binary, count)), file=log, flush=True)
            path = Path(tmp).resolve() / 'rates'
            package(path, 'rates', next(edits(0))[2])
            history(binary, path, count, log)
    result = audit(binary, args.log, count)
    if args.smoke:
        controls(binary, args.log, count)
    print(json.dumps(result, allow_nan=False, indent=2))
