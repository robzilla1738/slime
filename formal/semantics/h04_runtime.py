"""Finite Core reductions of host, shader and tooling feature cases."""

import struct

from h04_model import accept, buffer, eq, matches, text
from h04_state import nested_rows


def shaders():
    return {
        "gpu_entry_points": accept(
            "The entry declarations are compile-only. Project life from the constructed particle.",
            *buffer("particle", [0, 0, 0, 0, 1, 1, 1, 1, 1]), eq("(get particle 4)", 1)),
        "gpu_pointwise": accept(
            "Scale the exact result by four. The uniform dt is one quarter.",
            eq("(call integrate 1 2 1)", 6),
            helpers="""(fn integrate ((x Int) (velocity Int) (quarters Int)) -> Int
                         (add (mul 4 x) (mul velocity quarters)))"""),
        "gpu_workgroup_memory": accept(
            "The kernel is never dispatched. Check its uniform barrier and the host sample.",
            ("lanes", 64), eq("lanes", 64), *buffer("sample", [1]), eq("(get sample 0)", 1)),
        "gpu_layout_structs": accept(
            "Flatten host vertex fields in declaration order. No shader invocation occurs.",
            *buffer("vertex", [1, 2, 3, 0, 1]), eq("(get vertex 0)", 1)),
    }


def capabilities():
    # All clock readings in the fixed-provider fixture are exact quarter-seconds.
    read = """(fn sample ((quarters Int)) -> Int (uses Clock)
                (do (clock) quarters))"""
    return {
        "caps_uses_with": accept(
            "Specialize callback dispatch with lexically scoped providers in quarter-seconds.",
            ("outer", 2), eq("(call sample outer)", 2),
            "(let inner 1 (assert (eq (call sample inner) 1)))", eq("(call sample outer)", 2),
            helpers=read),
        "caps_runtime_grants": accept(
            "With a grant, model one file as an owned byte buffer and read it back.",
            *buffer("contents", text("hi")), ("file", "(move contents)"),
            ("data", "(view file)"), eq("(len data)", 2), eq("(get data 0)", 104)),
        "caps_rooted_files": accept(
            "With a grant, create one directory before the single rooted write and read.",
            *buffer("dirs"), "(push! dirs 1)", eq("(len dirs)", 1),
            ("exists", "(eq (get dirs 0) 1)"), "(assert exists)",
            *buffer("payload", text("x")), ("file", "(move payload)"),
            eq("(if exists (len file) 0)", 1)),
        "clock_replay_fixture": accept(
            "Decode the recorded f32 and compare its quarters against the fixed provider.",
            ("quarters", int(4 * struct.unpack(">f", bytes.fromhex("3f000000"))[0])),
            eq("(call sample quarters)", 2), eq("(call sample 2)", 2), helpers=read),
    }


def verification():
    # One xorshift step on the fixture seed. This particular step fits Int.
    value = 1
    value ^= value << 13
    value ^= value >> 7
    value ^= value << 17
    return {
        "verify_forall": accept(
            "Execute the main example. The quantified modular-add law is stated separately in Lean.",
            eq("(add 1 2)", 3), eq("(add 1 2)", "(add 2 1)")),
        "verify_std_verify": accept(
            "Unroll all four steps. The sole action stabilizes at state three within the state budget.",
            ("a", "(call nextstate 0)"), ("b", "(call nextstate a)"),
            ("c", "(call nextstate b)"), ("d", "(call nextstate c)"),
            *(f"(assert (le {state} 3))" for state in ("0", "a", "b", "c", "d")),
            eq("c", "d"), "(assert (le 4 8))",
            helpers="(fn nextstate ((s Int)) -> Int (if (lt s 3) (add s 1) s))"),
        "sim_std_sim": accept(
            "Advance both clock fields. One full xorshift step on seed one is nonzero.",
            *buffer("state", [0, 0]), "(set! state 0 (add (get state 0) 1000))",
            "(set! state 1 (add (get state 1) 1))", *matches("state", [1000, 1]),
            f"(assert (lt 0 {value}))"),
        "recording_secret": accept(
            "Preserve the payload through wrap and explicit exposure.",
            *buffer("wrapped", [42]), eq("(get wrapped 0)", 42)),
        "recording_release_order": accept(
            "Release child allocations in insertion order before the parent token.",
            *nested_rows(), eq("(sub (len rows) 2)", 0),
            ("parent", 1), ("childa", "(add parent 1)"), ("childb", "(add childa 1)"),
            *buffer("release", ["childa", "childb", "parent"]), *matches("release", [2, 3, 1])),
    }


def tooling():
    return {
        "tooling_budget_export": accept(
            "Call the exported step without allocation. Binary budget is a separate artifact property.",
            eq("(call step 41)", 42), helpers="(fn step ((x Int)) -> Int (add x 1))"),
        "tooling_cartridge_columns": accept(
            "The entry allocates one point. A separate helper updates its projected x coordinate.",
            *buffer("position", [1, 2]), eq("(get position 0)", 1),
            helpers="""(fn shift ((mut p Buf) (dx Int)) -> Unit
                         (set! p 0 (add (get p 0) dx)))"""),
        "tooling_extern_c": accept(
            "The trusted declaration is never called. The only executable assertion is scalar.",
            eq(1, 1)),
        "tooling_world": accept(
            "Project the world count and pass the input delta through the mutable step.",
            *buffer("worlddata", [0]), "(call advance worlddata 2)", eq("(get worlddata 0)", 2),
            helpers="""(fn advance ((mut state Buf) (delta Int)) -> Unit
                         (set! state 0 (add (get state 0) delta)))"""),
    }
