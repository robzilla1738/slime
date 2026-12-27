"""Reconstruct the mixed edit corpus and independently check observed test sets."""
from hashlib import sha256
from itertools import islice
import re

MAIN = "src/lib.slime"
LEAF = "fees/src/lib.slime"
ASSET = "policy.bin"
FEE = "pub fn fee() -> i32 { 1 }\n"


def snapshot(files):
    records = [name + "\0" + sha256(text.encode()).hexdigest() + "\n"
               for name, text in sorted(files.items())]
    return sha256("".join(records).encode()).hexdigest()


def edits(seed):
    manifest = ('[package]\nname = "{}"\nversion = "0.1.0"\nedition = "0.5"\n'
                '[lib]\npath = "src/lib.slime"\n')
    files = {
        "slime.toml": manifest.format("billing") + '[dependencies]\nfees = { path = "fees" }\n',
        "fees/slime.toml": manifest.format("fees"), LEAF: FEE, ASSET: "A",
    }
    state = seed

    def draw(n):
        nonlocal state
        state = (state * 1664525 + 1013904223) % (1 << 32)
        return state * n >> 32

    previous = None
    while True:
        size = 6 + draw(7)
        parents = [draw(i + 1) - 1 for i in range(size)]
        costs = [draw(100) + 1 for _ in parents]
        changed = draw(size)
        affected = []
        prices = [f"price {i}" for i in range(size)]
        # In this corpus a price passes only with its base chain of costs
        # and fee=1. An input pass always observes asset A. Reuse requires
        # matching the last completed plan, including across restarts.
        signatures = {"input": "A", "constant": 42}
        lines = ["use fees.*"]
        for i, parent in enumerate(parents):
            # Walk the dependency path independently of the generator's
            # forward propagation of totals and failure sets.
            path = [i]
            while parents[path[-1]] != -1:
                path.append(parents[path[-1]])
            total = 1 + sum(costs[j] for j in path)
            signatures[prices[i]] = tuple((j, costs[j]) for j in path)
            if changed in path:
                affected.append(prices[i])
            callee = "fee" if parent == -1 else f"node_{parent}"
            lines += [f"fn node_{i}() -> i32 {{ {callee}() + {costs[i]} }}",
                      f'test "{prices[i]}" {{ assert node_{i}() == {total} }}']
        lines += ['test "input" { let bytes = embed("policy.bin")',
                  ' assert bytes[0usize] == 65u8 }', 'test "constant" { assert 42 == 42 }', '']
        base = "\n".join(lines)
        if base == previous:
            continue
        previous = base

        def variant(value):
            copy = lines[:]
            index = 1 + 2 * changed
            copy[index] = copy[index].rsplit(" ", 2)[0] + f" {value} }}"
            return "\n".join(copy)

        broken = variant(costs[changed] + 1)
        for kind, path, text, failures in (
            ("graph", MAIN, base, []),
            ("transitive private edit", MAIN, broken, affected),
            ("asset while failing", ASSET, "B", affected + ["input"]),
            ("dependency while failing", LEAF, FEE.replace("1 }", "2 }"), prices + ["input"]),
            ("repair private", MAIN, base, prices + ["input"]),
            ("restart and restore asset", ASSET, "A", prices),
            ("restore dependency", LEAF, FEE, []),
            ("type error", MAIN, variant("false"), None),
            ("undo", MAIN, base, []),
            ("relocate", MAIN, "// offset\n" + broken, affected),
            ("revert", MAIN, base, []),
        ):
            files[path] = text
            yield dict(kind=kind, path=path, hash=sha256(text.encode()).hexdigest(),
                       inputs=snapshot(files), failures=None if failures is None else sorted(failures)), signatures


def audit(rows, count, seed, compiler):
    generation = 0
    by_revision, by_inputs, previous_passes = {}, {}, {}
    stats = dict(compiler=compiler, seed=seed, edits=count, matched=count + 1,
                 restarts=0, diagnostics=0, failures=0, executed=0, reused=0)
    for i, (edit, tests) in enumerate(islice(edits(seed), count + 1)):
        if edit["kind"] == "restart and restore asset":
            generation = 0
            stats["restarts"] += 1
        generation += 1
        row = next(rows, None)
        why = f"selection evidence mismatch at seed {seed}, edit {i}"
        if not isinstance(row, dict):
            raise ValueError(why)
        observed = row.get("observed")
        revision = row.get("revision")
        inputs = edit["inputs"]
        if (not isinstance(revision, str) or not re.fullmatch("[0-9a-f]{64}", revision)
                or by_revision.setdefault(revision, inputs) != inputs
                or by_inputs.setdefault(inputs, revision) != revision
                or row != dict(edit, i=i, generation=generation, observed=observed, revision=revision)
                or type(row["i"]) is not int or type(row["generation"]) is not int
                or not isinstance(observed, dict)):
            raise ValueError(why)
        if edit["failures"] is None:
            stats["diagnostics"] += 1
            if observed != dict(fresh=["E0301"], selected=["E0301"]):
                raise ValueError(why)
            continue
        reused = observed.get("reused")
        passes = {name: key for name, key in tests.items() if name not in edit["failures"]}
        if (not isinstance(reused, list) or not all(isinstance(name, str) for name in reused)
                or reused != sorted(set(reused))
                or any(name not in passes or previous_passes.get(name) != passes[name] for name in reused)):
            raise ValueError(why)
        previous_passes = passes
        if observed != dict(fresh=edit["failures"], selected=edit["failures"],
                            tests=sorted(tests), reused=reused):
            raise ValueError(why)
        stats["failures"] += len(edit["failures"])
        stats["executed"] += len(tests) - len(reused)
        stats["reused"] += len(reused)
    summary = next(rows, None)
    end = object()
    if (summary != stats or any(type(summary[k]) is not type(v) for k, v in stats.items())
            or (count >= 11 and not stats["reused"]) or next(rows, end) is not end):
        raise ValueError("selection totals, compiler or trace length mismatch")
    return stats
