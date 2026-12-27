"""Held-out purchase inputs and matched native edits for late cancellation."""

import random

from cancel_variant import variant


def groups(seed: int, count: int) -> list[dict[str, int]]:
    rng = random.Random(seed)
    # Reserve consecutive keys for the prior, cancelled and competing orders.
    keys = rng.sample(range(10000, 89999, 3), count)
    reserved = {key + offset for key in keys for offset in range(3)}
    prices = rng.sample([n for n in range(1, 100000) if n not in reserved], count)
    # Cover distinct combinations of five SQL expressions and three binary
    # source edits before reusing a combination. Keep the high digits random.
    salts = rng.sample(range(1, 100000), count)
    patterns = list(range(40))
    result = []
    for i, (first, cents, salt) in enumerate(zip(keys, prices, salts, strict=True)):
        if i % 40 == 0:
            rng.shuffle(patterns)
        result.append(dict(first=first, cents=cents, salt=salt * 40 + patterns[i % 40]))
    return result


def candidate(spec: dict[str, int], name: str) -> tuple[str, str]:
    """Change the implementation identically across the three verdict roles."""
    source = variant(name)
    salt = spec["salt"]
    assert type(salt) is int and 0 < salt < 4000000
    # Numbered parameters reuse the two original binds even for repeated terms.
    # All price calculations stay in the signed SQLite integer domain for u32.
    flags, formula = divmod(salt, 5)
    amount = (
        f"(?2/{salt})*{salt} + ?2%{salt}",
        f"coalesce(nullif(?2,{salt}),{salt})",
        f"(?2 & {salt}) | (?2 & ~{salt})",
        f"min(?2,{salt}) + max(?2,{salt}) - {salt}",
        f"CASE WHEN ?2 < {salt} THEN ?2 ELSE (?2-{salt})+{salt} END",
    )[formula]
    sql = f"INSERT INTO purchases(id,cents) VALUES(?1,{amount})"
    edits = {"INSERT INTO purchases(id,cents) VALUES(?,?)": sql}
    if flags & 1:
        first = "    let first = match create.bind_i64(1i32,id) { Ok(_) => true, Err(_) => false }"
        second = "    let second = match create.bind_i64(2i32,cents) { Ok(_) => true, Err(_) => false }"
        edits[first + "\n" + second] = second + "\n" + first
    if flags & 2:
        edits["""        if amount != cents { return bad(409u32) }
        return receipt(found, amount)"""] = """        if amount == cents { return receipt(id, cents) }
        return bad(409u32)"""
    if flags & 4:
        edits["""            if eof {
                return match tx."""] = """            if !eof {
                let _ = tx.rollback()
                return bad(503u32)
            }
            return match tx."""
        edits["""            }
            let _ = tx.rollback()
            return bad(503u32)
        }"""] = "        }"
    for marker, replacement in edits.items():
        assert source.count(marker) == 1, marker
        source = source.replace(marker, replacement)
    return source, sql
