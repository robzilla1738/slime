"""Independent integer reference. Deliberately separate from Slime and the renderer."""


def uint(value, high=2**32 - 1):
    if type(value) is not int or not 0 <= value <= high:
        raise ValueError(f"expected integer in 0..{high}, got {value!r}")
    return value


def winner(points, query):
    x, y, radius = (uint(query[k], 65535 if k == "radius" else 32767) for k in ("x", "y", "radius"))
    seen = set()
    best = None
    for row in points:
        key = uint(row["id"])
        if key in seen:
            raise ValueError("duplicate ID")
        seen.add(key)
        dx = uint(row["x"], 32767) - x
        dy = uint(row["y"], 32767) - y
        capacity = uint(row["capacity"])
        closed = row.get("closed", False)
        if type(closed) is not bool:
            raise ValueError("closed must be a boolean")
        if not capacity or closed:
            continue
        score = dx * dx + dy * dy
        if score <= radius * radius and (best is None or (score, key) < best):
            best = score, key
    return best and best[1]
