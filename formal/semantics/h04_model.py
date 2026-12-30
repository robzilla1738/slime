"""Small constructors for hand-translated, finite H04 Core programs."""

from dataclasses import dataclass
from functools import reduce


@dataclass(frozen=True)
class Witness:
    source: str
    reason: str
    diagnostic: str = ""
    refusal: str = ""
    repair: str = ""


def sequence(steps, tail):
    """A pair binds a local through the remaining block. All other steps run once."""
    for step in reversed(steps):
        if isinstance(step, tuple):
            name, value = step
            tail = f"(let {name} {value}\n {tail})"
        else:
            tail = f"(do {step}\n {tail})"
    return tail


def program(*steps, helpers="", tail=0):
    return f"(program\n{helpers}\n(fn probe () -> Int\n {sequence(steps, tail)}))\n"


def accept(reason, *steps, helpers=""):
    return Witness(program(*steps, helpers=helpers), reason)


def eq(left, right):
    return f"(assert (eq {left} {right}))"


def total(terms):
    return reduce(lambda x, y: f"(add {x} {y})", terms, "0")


def buffer(name, values=()):
    return [(f"mut {name}", "(buf)"), *(f"(push! {name} {value})" for value in values)]


def matches(name, values):
    return [eq(f"(len {name})", len(values)),
            *(eq(f"(get {name} {i})", value) for i, value in enumerate(values))]


def text(value):
    return list(value.encode("utf-8"))


def joined(*values):
    return "(tasks " + " ".join(f"(spawn {value})" for value in values) + ")"
