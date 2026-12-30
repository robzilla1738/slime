"""Core witnesses for owned values, borrowed data, tasks and containers."""

from h04_model import accept, buffer, eq, joined, matches, text, total


def nested_rows():
    # Flatten the outer slots but retain the two separate owned allocations.
    return [
        *buffer("a", [11]), *buffer("b", [12]),
        ("first", "(move a)"), ("second", "(move b)"),
        *buffer("rows", ["(get first 0)", "(get second 0)"]),
        eq("(len rows)", 2), eq("(get rows 0)", 11),
    ]


def ownership():
    return {
        "ownership_move_copy": accept(
            "Copy the scalar product independently. Move the owned UTF-8 buffer.",
            ("a", 1), ("b", "a"), eq("a", 1), eq("b", 1),
            *buffer("o", text("hi")), ("p", "(move o)"), *matches("p", text("hi"))),
        "ownership_clone_derive": accept(
            "Allocate independent storage from the single borrowed element.",
            *buffer("original", [1]), *buffer("duplicate", ["(get original 0)"]),
            eq("(get duplicate 0)", "(get original 0)"), eq("(len original)", 1)),
        "ownership_parameter_modes": accept(
            "Call a shared reader, an exclusive updater and a consuming function in order.",
            *buffer("boxdata", [1]), eq("(call readbox boxdata)", 1), "(call bump boxdata)",
            eq("(call readbox boxdata)", 2), eq("(call consume (move boxdata))", 2),
            helpers="""(fn readbox ((x Buf)) -> Int (get x 0))
            (fn bump ((mut x Buf)) -> Unit (set! x 0 (add (get x 0) 1)))
            (fn consume ((take x Buf)) -> Int (get x 0))"""),
        "ownership_returned_views": accept(
            "Track lender identity through a return. Trim the second view by index.",
            *buffer("name", text("tea")), *buffer("quantity", [2]),
            ("label", "(call readtext name)"), "(set! quantity 0 (add (get quantity 0) 1))",
            *matches("label", text("tea")), *buffer("a", text("a")), *buffer("b", text(" b ")),
            ("selected", "(call selecttext a b)"), eq("(get selected 1)", ord("b")),
            helpers="""(fn readtext ((x Buf)) -> View (from x) (view x))
            (fn selecttext ((a Buf) (b Buf)) -> View (from b) (view b))"""),
        "ownership_view_spans": accept(
            "Move the parser input and take the full-length span from the surviving owner.",
            *buffer("raw", text("hello")), ("owned", "(move raw)"),
            ("token", "(view owned)"), *matches("token", text("hello"))),
        "ownership_view_struct_field": accept(
            "Split aggregate fields. Rebinding one field retires only the previous lender.",
            *buffer("old", text("old")), *buffer("peer", text("peer")), *buffer("next", text("tea")),
            ("first", "(view old)"), ("second", "(view peer)"), ("replacement", "(view next)"),
            "(clear! old)", *(f"(push! old {b})" for b in text("new")),
            *matches("replacement", text("tea")), *matches("second", text("peer"))),
        "ownership_reassign_slice": accept(
            "Single-assignment view names preserve the saved lender. Split exclusive epochs around a read.",
            *buffer("first", [10, 20]), *buffer("second", [30, 40, 50]),
            ("saved", "(view first)"), ("window", "(view second)"),
            eq("(get saved 1)", 20), "(set! first 1 99)",
            eq("(get window 1)", 40), eq("(get window 2)", 50),
            *buffer("data", [1, 2, 3]), ("mut a", "(mview data)"), "(set! a 1 8)",
            ("shared", "(view data)"), eq("(get shared 1)", 8),
            ("mut b", "(mview data)"), "(set! b 2 9)", eq("(get data 2)", 9)),
        "ownership_vec_place_index": accept(
            "Project quantities. The shared loan ends before growth and exclusive element access.",
            *buffer("items", [2]), ("first", "(view items)"), ("saved", "(get first 0)"),
            "(push! items 3)", ("mut second", "(mview items)"),
            "(set! second 1 (add (get second 1) 1))", "(set! items 0 5)",
            eq("saved", 2), *matches("items", [5, 4])),
        "ownership_raii_nested": accept(
            "Move both child allocations before the outer scope closes.", *nested_rows()),
        "ownership_scoped_mut": accept(
            "Each temporary exclusive view ends before creating the next one.",
            *buffer("pair", [1, 2]), ("mut a", "(mview pair)"), "(set! a 0 (add (get a 0) 1))",
            ("mut b", "(mview pair)"), "(set! b 1 (add (get b 1) 1))", *matches("pair", [2, 3])),
    }


def tasks():
    return {
        "tasks_borrow_until_join": accept(
            "Join both shared readers before overwriting the captured buffer.",
            *buffer("data", [20, 22]), ("window", "(view data)"),
            ("sum", joined("(get window 0)", "(get window 1)")),
            "(set! data 0 0)", "(set! data 1 0)", eq("sum", 42), eq("(get data 0)", 0)),
        "tasks_generic_transfer": accept(
            "Specialize the generic relay and collect its single successful send at join.",
            ("received", joined("(call relay 42)")), eq("received", 42),
            helpers="""(fn publish ((x Int)) -> Int x)
            (fn relay ((x Int)) -> Int (call publish x))"""),
        "tasks_generic_callbacks": accept(
            "Specialize both callbacks. Represent the exact 2^40 payload using two 32-bit words.",
            *buffer("counter", [41]), "(call bump counter)", eq("(get counter 0)", 42),
            ("high", joined("(call publish 256)")), ("low", joined("(call publish 0)")),
            eq("high", (1 << 40) >> 32), eq("low", (1 << 40) & 0xffffffff),
            helpers="""(fn bump ((mut c Buf)) -> Unit (set! c 0 (add (get c 0) 1)))
            (fn publish ((x Int)) -> Int x)"""),
        "tasks_bounded_channel": accept(
            "One producer, two slots. Empty receives observe no values and the third send fails.",
            *buffer("fifo"), ("capacity", 2), eq("(len fifo)", 0),
            "(assert (lt (len fifo) capacity))", "(push! fifo 11)",
            "(assert (lt (len fifo) capacity))", "(push! fifo 42)",
            eq("(if (lt (len fifo) capacity) 73 0)", 0), ("closed", "true"),
            "(assert closed)", eq("(if (lt 0 (len fifo)) 1 0)", 1), eq("(get fifo 0)", 11)),
        "tasks_par_for": accept(
            "Both atomic additions commute. Join exactly one addend per iteration.",
            eq(joined(*([1] * 8)), 8), eq(joined(*(f"(add {i} 1)" for i in range(4))), 10)),
    }


def collections():
    return {
        "columns_projection": accept(
            "Project the position column. The transfers preserve its single row.",
            *buffer("positions", [0]), ("projection", "(view positions)"), eq("(len projection)", 1),
            ("rows", "(move positions)"), eq("(len rows)", 1),
            *buffer("tabledata", [0]), ("cols", "(move tabledata)"), eq("(len cols)", 1)),
        "table_generations": accept(
            "Reusing one slot increments its generation. Lookup of the old generation fails.",
            *buffer("rows"), eq("(len rows)", 0), ("first", 0), "(push! rows 5)",
            eq("(len rows)", 1), eq("(get rows 0)", 5), "(clear! rows)", eq("(len rows)", 0),
            ("second", "(add first 1)"), "(push! rows 9)", "(assert (lt first second))",
            eq("(if (eq first second) (get rows 0) -1)", -1), eq("(get rows 0)", 9)),
        "linear_consume": accept(
            "Destructure the transaction once in a take parameter.",
            *buffer("tx", [7]), eq("(call finish (move tx))", 7),
            helpers="(fn finish ((take tx Buf)) -> Int (get tx 0))"),
        "map_set_deterministic": accept(
            "Represent insertion order with parallel key and value columns. Skip the duplicate.",
            *buffer("keys", text("ba")), *buffer("values", [2, 1]),
            eq("(if (eq (get keys 1) 97) (get values 1) -1)", 1),
            eq("(if (eq (get keys 0) 109) 1 (if (eq (get keys 1) 109) 1 0))", 0),
            "(push! keys 99)", "(push! values 3)", eq("(len keys)", 3),
            eq(total(f"(get values {i})" for i in range(3)), 6),
            *buffer("members", [2, 1]), eq("(if (eq 2 (get members 0)) 0 1)", 0),
            eq("(len members)", 2), eq("(sub (len keys) 1)", 2)),
        "no_alloc_pure": accept(
            "Unroll the five scalar loop iterations without a buffer.", eq(total(range(5)), 10)),
    }
