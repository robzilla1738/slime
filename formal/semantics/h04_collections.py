"""Finite collection operations using Core buffers, views and scalar state."""

from functools import cache

from h04_model import accept, buffer, eq, matches, text, total


def vector(values, *steps):
    return [*buffer("items", values), *steps]


def length(n):
    return eq("(len items)", n)


def pop(values, index):
    # Retain and rewrite the surviving elements after releasing the old extent.
    keep = [i for i in range(len(values)) if i != index]
    return vector(values, ("removed", f"(get items {index})"),
                  *((f"saved{i}", f"(get items {i})") for i in keep), "(clear! items)",
                  *(f"(push! items saved{i})" for i in keep), eq("removed", values[index]),
                  *matches("items", [values[i] for i in keep]))


def exchange():
    return vector([1, 2], ("first", "(get items 0)"), "(set! items 0 (get items 1))",
                  "(set! items 1 first)", *matches("items", [2, 1]))


def slice_cases(values):
    return {
        "as_slice": vector(values, ("s", "(view items)"), eq("(len s)", len(values))),
        "as_mut_slice": vector(values, ("mut s", "(mview items)"), eq("(len s)", len(values))),
        "split_at": vector([1, 2], "(assert (le 1 (len items)))"),
        "split_at_mut": vector([1, 2], ("mut s", "(mview items)"), ("pivot", 1),
                               "(assert (le pivot (len s)))", eq("pivot", 1), eq("(sub (len s) pivot)", 1)),
        "swap": exchange(),
    }


def vectors():
    return {
        **slice_cases([3]),
        "new": vector([], length(0)), "is_empty": vector([], length(0)),
        "with_capacity": vector([], length(0)), "reserve": vector([], length(0)),
        "len": vector([1], length(1)), "push": vector([10], length(1)),
        "pop": pop([5], 0), "clear": vector([1], "(clear! items)", length(0)),
        "get": vector([9], eq("(get items 0)", 9), "(assert (le (len items) 1))"),
        "get_mut": vector([9], ("mut slot", "(mview items)"), "(assert (lt 0 (len slot)))"),
        "first": vector([2, 4], eq("(get items 0)", 2)),
        "last": vector([2, 4], eq("(get items (sub (len items) 1))", 4)),
        "first_mut": vector([2], ("mut s", "(mview items)"), "(assert (lt 0 (len s)))"),
        "last_mut": vector([2], ("mut s", "(mview items)"), "(assert (le 0 (sub (len s) 1)))"),
        "remove": pop([1, 2], 0), "swap_remove": pop([1, 2], 0), "reverse": exchange(),
        "next": vector(text("a,b"), eq("(get items 1)", 44), eq("(get items 0)", 97)),
        "truncate": vector([1, 2], ("keep", "(get items 0)"), "(clear! items)", "(push! items keep)", length(1)),
        "insert": vector([1, 3], "(push! items (get items 1))", "(set! items 1 2)", *matches("items", [1, 2, 3])),
        "extend": vector([], *buffer("other", [4]), "(push! items (get other 0))", length(1)),
        "drain": pop([1, 2, 3], 1) + [*buffer("drained", ["removed"]), eq("(len drained)", 1)],
        "dedup": vector([1, 1, 2], ("skip", "(if (eq (get items 0) (get items 1)) 1 0)"),
                        eq("(sub (len items) skip)", 2)),
        "min": vector([5, 2], eq("(if (lt (get items 0) (get items 1)) (get items 0) (get items 1))", 2)),
        "max": vector([5, 2], eq("(if (lt (get items 0) (get items 1)) (get items 1) (get items 0))", 5)),
        "chunks": vector(range(1, 5), eq("(div (add (len items) 1) 2)", 2)),
        "windows": vector(range(1, 5), eq("(add (sub (len items) 2) 1)", 3)),
        "join": vector([97, 98], *buffer("joined", ["(get items 0)", 44, "(get items 1)"]),
                       *matches("joined", text("a,b"))),
        "find": vector([1, 4], eq("(if (lt 2 (get items 0)) (get items 0) (get items 1))", 4)),
        "retain_mut": vector([1, 2], eq(total(f"(if (lt 1 (get items {i})) 1 0)" for i in range(2)), 1)),
        "sort_by": vector([3, 1], eq("(if (lt (get items 1) (get items 0)) (get items 1) (get items 0))", 1)),
        "clone": vector([7], *buffer("duplicate", ["(get items 0)"]), eq("(len duplicate)", 1)),
        "iter": vector([2, 3], eq("(add (get items 0) (get items 1))", 5)),
    }


def assoc(key, value, *steps):
    return [*buffer("keys", [key]), *buffer("vals", [value]), *steps]


def lookup(key, value):
    return assoc(key, value, eq(f"(if (eq (get keys 0) {key}) (get vals 0) -1)", value))


def maps():
    removal = assoc(1, 2, eq("(get vals 0)", 2), "(clear! keys)", "(clear! vals)", eq("(len keys)", 0))
    return {
        "new": vector([], length(0)), "with_capacity": vector([], length(0)), "is_empty": vector([], length(0)),
        "len": assoc(1, 2, eq("(len keys)", 1)),
        "clear": assoc(1, 2, "(clear! keys)", "(clear! vals)", eq("(len keys)", 0)),
        "insert": lookup(3, 9), "get": lookup(3, 9), "entry": lookup(1, 5),
        "get_mut": assoc(3, 9, ("mut s", "(mview vals)"), eq("(get keys 0)", 3), eq("(len s)", 1)),
        "contains_key": assoc(1, 2, eq("(get keys 0)", 1)),
        "remove": removal, "swap_remove": removal, "keys": assoc(1, 2, eq("(len keys)", 1)),
        "values": assoc(1, 2, eq("(get vals 0)", 2)),
    }


def sets():
    return {
        "new": vector([], length(0)), "with_capacity": vector([], length(0)), "is_empty": vector([], length(0)),
        "len": vector([1], length(1)), "clear": vector([1], "(clear! items)", length(0)),
        "contains": vector([4], eq("(get items 0)", 4)),
        "insert": vector([4], eq("(if (eq (get items 0) 4) 0 1)", 0)),
        "remove": pop([4], 0), "swap_remove": pop([4], 0),
        "union": vector([1], *buffer("other", [2]), eq("(if (eq (get items 0) (get other 0)) 1 2)", 2)),
        "intersection": vector([1], *buffer("other", [1]), eq("(if (eq (get items 0) (get other 0)) 1 0)", 1)),
        "difference": vector([1, 2], *buffer("other", [2]),
                             eq(total(f"(if (eq (get items {i}) (get other 0)) 0 1)" for i in range(2)), 1)),
    }


def arrays():
    return {
        **slice_cases([1, 2]), "len": vector([1, 2, 3], length(3)), "is_empty": vector([1, 2], "(assert (lt 0 (len items)))"),
        "get": vector([4, 5], eq("(get items 1)", 5)),
        "fill": vector([0, 0], "(set! items 0 7)", "(set! items 1 7)", eq("(get items 1)", 7)),
        "copy_from": vector([0, 0], *buffer("source", [3, 4]), "(set! items 0 (get source 0))",
                            "(set! items 1 (get source 1))", eq("(get items 1)", 4)),
        "sort_by": vector([3, 1, 2], ("minimum", "(if (lt (get items 0) (get items 1)) (get items 0) (get items 1))"),
                          eq("(if (lt (get items 2) minimum) (get items 2) minimum)", 1)),
        "iter": vector([1, 2, 3], eq(total(f"(get items {i})" for i in range(3)), 6)),
    }


def slices():
    """The Slice examples borrow an array before observing or mutating it."""
    def read(values, *steps):
        return [*buffer("owner", values), ("items", "(view owner)"), *steps]

    def write(values, *steps):
        return [*buffer("owner", values), ("mut items", "(mview owner)"), *steps]

    return {
        "as_slice": read([1, 2], length(2)), "as_mut_slice": write([1, 2], length(2)),
        "len": read([1, 2, 3], length(3)), "is_empty": read([1, 2], "(assert (lt 0 (len items)))"),
        "get": read([4, 5], eq("(get items 1)", 5)),
        "fill": write([0, 0], "(set! items 0 7)", "(set! items 1 7)", eq("(get items 1)", 7)),
        "copy_from": write([0, 0], *buffer("source", [3, 4]), "(set! items 0 (get source 0))",
                           "(set! items 1 (get source 1))", eq("(get items 1)", 4)),
        "sort_by": write([3, 1, 2], ("minimum", "(if (lt (get items 0) (get items 1)) (get items 0) (get items 1))"),
                         ("first", "(if (lt (get items 2) minimum) (get items 2) minimum)"),
                         "(set! items 0 first)", eq("(get items 0)", 1)),
        "iter": read([1, 2, 3], eq(total(f"(get items {i})" for i in range(3)), 6)),
        "split_at": read([1, 2], "(assert (le 1 (len items)))"),
        "split_at_mut": write([1, 2], ("pivot", 1), "(assert (le pivot (len items)))",
                              eq("pivot", 1), eq("(sub (len items) pivot)", 1)),
        "swap": write([1, 2], ("first", "(get items 0)"), ("second", "(get items 1)"),
                      "(set! items 0 second)", "(set! items 1 first)", *matches("items", [2, 1])),
    }


def storage():
    return {
        "new": vector([], length(0)), "is_empty": vector([], length(0)), "len": vector([1], length(1)),
        "reserve": vector([], length(0)), "capacity": vector([], ("capacity", 4), "(assert (le 4 capacity))"),
        "clear": vector([1], "(clear! items)", length(0)), "push": vector([5], length(1)),
        "try_push": vector([], "(assert (lt (len items) 2))", "(push! items 5)", length(1)),
        "get": vector([9], eq("(get items 0)", 9)),
        "set": vector([1], "(set! items 0 7)", eq("(get items 0)", 7)),
        "pop": pop([3], 0), "remove": pop([3], 0), "swap_remove": pop([3], 0),
        "retain_mut": vector([1], "(assert (le (get items 0) 1))", "(clear! items)", length(0)),
        "project": vector([1], *buffer("other", [2]), ("selected", "(view items)"), eq("(len selected)", 1)),
        "into_table": vector([4], ("rows", "(move items)"), eq("(len rows)", 1)),
    }


def tables(cols):
    return {
        **{k: cols[k] for k in ("new", "is_empty", "len", "remove", "swap_remove", "retain_mut")},
        "with_capacity": vector([], length(0)), "try_insert": cols["try_push"], "into_columns": cols["into_table"],
        "insert": vector([5], ("index", 0), eq("(get items index)", 5)),
        "get": vector([3], ("index", 0), eq("(get items index)", 3)),
        "for_each_pair_mut": vector([1, 2], "(set! items 0 (add (get items 0) (get items 1)))", eq("(get items 0)", 3)),
    }


def iterators():
    def fold(xs, expr, result):
        return vector(xs, eq(total(expr.format(x=f"(get items {i})") for i in range(len(xs))), result))

    return {
        "filter": fold([1, 2, 3, 4], "(if (lt 2 {x}) {x} 0)", 7),
        "map": fold([1, 2, 3], "(mul {x} 2)", 12),
        "fold": vector([1, 2, 3], eq(total([10, "(get items 0)", "(get items 1)", "(get items 2)"]), 16)),
        "sum": fold([1, 2, 3], "{x}", 6), "count": fold([1, 2, 3], "(if (lt 1 {x}) 1 0)", 2),
        "any": fold([1, 2, 3], "(if (eq {x} 2) 1 0)", 1), "all": fold([2, 4, 6], "(if (lt 0 {x}) 1 0)", 3),
        "enumerate": vector([10, 20], eq(total(f"(if (eq {i} 1) (get items {i}) 0)" for i in range(2)), 20)),
        "zip": vector([1, 2], *buffer("other", [10, 20]),
                      eq(total(f"(mul (get items {i}) (get other {i}))" for i in range(2)), 50)),
        "skip": vector([1, 2, 3, 4], eq("(add (get items 2) (get items 3))", 7)),
        "take": vector([1, 2, 3, 4], eq("(add (get items 0) (get items 1))", 3)),
        "rev": vector([1, 2, 3], eq("(get items (sub (len items) 1))", 3)),
        "chain": vector([1, 2], *buffer("other", [3, 4]),
                        eq(total(f"(get {name} {i})" for name in ("items", "other") for i in range(2)), 10)),
        "flat_map": fold([1, 2], "(add {x} (mul {x} 10))", 33),
        "find": vector([1, 4, 6], eq("(if (lt 3 (get items 0)) (get items 0) (get items 1))", 4)),
        "collect": vector([1, 2, 3], *buffer("result", [f"(add (get items {i}) 1)" for i in range(3)]),
                          eq("(len result)", 3), eq("(get result 0)", 2)),
    }


@cache
def cases():
    columns = storage()
    columns["with_capacity"] = columns["capacity"]
    return {
        "Vec": vectors(), "Map": maps(), "Set": sets(),
        "MapEntry": {"or_insert": lookup(2, 7), "or_insert_with": lookup(2, 7)},
        "Array": arrays(), "Slice": slices(), "columns": columns, "table": tables(columns),
        "Iter": iterators(), "Range": {
            "step_by": [eq(total(range(0, 6, 2)), 6)],
            "rev": [eq(list(reversed(range(4)))[-1], 0)],
        },
    }


def collection(ty, method):
    steps = cases().get(ty, {}).get(method)
    if steps:
        return accept(f"Finite buffer observation of {ty}.{method}.", *steps)
    return None
