"""Partition every directed dependency matrix by its successive ready sets."""

from pathlib import Path
import sys


def members(bits):
    while bits:
        bit = bits & -bits
        yield bit.bit_length() - 1
        bits -= bit


def classes(n, width, loops):
    """Rows are independent. A blocked row must touch an unfinished column.
    The latest such condition implies all earlier ones, since done only grows.
    Count choices for a row exactly once, when ready or permanently blocked.
    """
    full = (1 << n) - 1

    def visit(done, prev, prior_blocked, matrix, weight):
        active = (1 << min(n, width + done.bit_count())) - 1
        live = active ^ done
        # Terminal class. Every live row stays blocked. Rows still outside
        # the admission window can choose their dependencies freely.
        count = weight << ((n - active.bit_count()) * (n if loops else n - 1))
        witness = matrix
        for row in members(live):
            possible = full if loops else full ^ (1 << row)
            count *= (1 << possible.bit_count()) - (1 << done.bit_count())
            witness |= (possible & ~done) << (6 * row)
        if count:
            yield witness, int(done == full), count

        ready = live
        while ready:
            choices = weight
            witness = matrix
            for row in members(ready):
                # This row needs only completed tasks. If it was blocked on
                # the last round at least one dependency just completed.
                choices *= (1 << done.bit_count()) - (
                    (1 << prev.bit_count()) if prior_blocked & (1 << row) else 0
                )
                witness |= done << (6 * row)
            if choices:
                yield from visit(done | ready, done, live ^ ready, witness, choices)
            ready = (ready - 1) & live

    yield from visit(0, 0, 0, 0, 1)


def finishes(n, slots, mask):
    # Independent oracle. Complete one eligible task at a time in reverse
    # index order, admitting a new child after each completion.
    done = 0
    for k in range(n):
        for i in reversed(range(min(n, k + slots))):
            if not done & (1 << i) and not ((mask >> (6 * i)) & 63 & ~done):
                done |= 1 << i
                break
        else:
            return False
    return True


def source(n):
    items = ["pub fn graph(slots: u64, mask: u64) -> u64 {",
             "let complete = AtomicU64.new(0u64)"]
    for i in range(n):
        for j in range(n):
            items.append(f"let c{i}{j}: Chan<u64> = Chan.bounded(1usize)")
    items.append("tasks(max: slots) {")
    for i in range(n):
        items.append("spawn {")
        for j in range(n):
            bit = 1 << (6 * i + j)
            items += [f"if (mask & {bit}u64) != 0u64 {{",
                      f"match c{i}{j}.recv_wait(18446744073709551615u64) {{",
                      "RecvWaitResult.Item(_) => {}, _ => { return 1i32 },", "}", "}"]
        items.append(f"let _ = complete.fetch_add({1 << i}u64)")
        for j in range(n):
            items.append(f"let _ = c{j}{i}.send(1u64)")
        items.append("}")
    items += ["}", "complete.load()", "}"]
    return "\n".join(items) + "\n"


MAIN = """
fn number(s: str) -> u64 {
    let b = s.as_bytes()
    let mut number = 0u64
    for i in 0usize..b.len() {
        number = number * 10u64 + (b[i] - 48u8).to_u64()
    }
    number
}
pub fn main() uses { Process } {
    let slots = number(Process.arg(1u32).as_str())
    let mask = number(Process.arg(2u32).as_str())
    println(graph(slots, mask))
}
"""


def generate(root):
    root.mkdir(exist_ok=True, parents=True)
    for n in range(1, 7):
        program = source(n)
        (root / f"graph{n}.slime").write_text(program)
        (root / f"native{n}.slime").write_text(program + MAIN)
        with (root / f"cases{n}.txt").open("w") as out:
            for slots in range(1, 7):
                seen = set()
                for loops in [False, True]:
                    total = success = 0
                    for mask, ok, weight in classes(n, slots, loops):
                        total += weight
                        success += weight * ok
                        assert finishes(n, slots, mask) == bool(ok)
                        if mask not in seen:
                            print(slots, mask, ok, file=out)
                            seen.add(mask)
                    assert total == 1 << (n * (n if loops else n - 1))
                    print(n, slots, loops, total, success, len(seen))


if __name__ == "__main__":
    generate(Path(sys.argv[1]))
