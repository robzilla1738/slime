"""Core static errors and executable side conditions for H04 refusal cases."""

from h04_model import Witness, buffer, program, text


def check_rule(reason, code, condition, invalid, repaired):
    """Encode an extra static premise as a total Core function on the fixture's inputs."""
    assert len(invalid) == len(repaired)
    args = " ".join(f"(arg{i} Int)" for i in range(len(invalid)))
    helper = f"(fn permitted ({args}) -> Int (if {condition} 1 0))"

    def applied(values):
        return program(helpers=helper, tail=f"(call permitted {' '.join(map(str, values))})")

    return Witness(applied(invalid), reason, refusal=code, repair=applied(repaired))


def refusals():
    return {
        "refusal_use_after_move": Witness(
            program(*buffer("a", text("hi")), ("b", "(move a)"), tail="(len a)"),
            "The original owner cannot be read after the move.", "C0201", "E0407"),
        "refusal_borrow_parent": Witness(
            program(*buffer("product", text("tea")), ("label", "(view product)"),
                    "(clear! product)", tail="(len label)"),
            "A live field loan forbids replacing the containing storage.", "C0202", "E0404"),
        "refusal_private_effect": Witness(
            program(helpers="""(fn frame () -> Int (clock))
                        (fn sample () -> Int (call frame))
                        (pub fn tick () -> Int (call sample))""", tail="(call tick)"),
            "A public caller must declare the clock effect even through a private helper.",
            "C0301", "E0315"),
        "refusal_linear_unconsumed": check_rule(
            "Every exit consumes exactly one transaction. The early exit consumes none.",
            "E_LINEAR_UNCONSUMED", "(if (eq arg0 1) (eq arg1 1) false)", [0, 1], [1, 1]),
        "refusal_no_alloc_heap": check_rule(
            "The heap allocations in a no_alloc function must fit a zero allocation budget.",
            "E_ALLOC_IN_NO_ALLOC", "(le arg0 arg1)", [1, 0], [0, 0]),
        "refusal_gpu_divergent_barrier": check_rule(
            "The branch admits 32 of 64 lanes to the same barrier. All active lanes must arrive.",
            "E_GPU_DIVERGENT_BARRIER", "(eq arg0 arg1)", [32, 64], [64, 64]),
        "refusal_gpu_binding_alias": check_rule(
            "Distinct bindings are required when the destination is writable.",
            "E_GPU_BINDING_ALIAS", "(if (eq arg0 arg1) (eq arg2 0) true)", [0, 0, 1], [0, 1, 1]),
        "refusal_unknown_net_op": check_rule(
            "Operation lookup must find a declared Net member. Compare the DNS name with a valid operation.",
            "E0310", "(eq arg0 1)", [int("dns_resolve" in NET_OPS)], [int("tcp_listen" in NET_OPS)]),
        "refusal_clock_precision": check_rule(
            "Clock.Fixed requires an f32 argument. No implicit precision conversion occurs.",
            "E0301", "(eq arg0 32)", [64], [32]),
        "refusal_str_in_task": check_rule(
            "A borrowed str return must not cross a task boundary.",
            "E0409", "(eq arg0 arg1)", [1, 0], [0, 0]),
        "refusal_literal_width": check_rule(
            "The result of identity specializes to u8. Check both endpoints after inference.",
            "E0319", "(if (le 0 arg0) (le arg0 255) false)", [256], [255]),
    }


NET_OPS = {"tcp_connect", "tcp_connect_host", "tcp_listen", "tcp_listen_addr", "wait"}
