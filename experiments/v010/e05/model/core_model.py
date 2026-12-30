"""Independent executable model of Core Slime ownership.

This module is deliberately standalone: it shares no code with the Slime
compiler or its checker.  It models moves of owning values and one kind of
view (a shared, immutable view into an owner's buffer), plus the rule that
storing a view through any mutable receiver extends the source loan to that
receiver.  A view remembers the buffer generation it was created against; a
mutation/move bumps or kills that generation, so a later read is refused as a
stale view.

There are three entry points:

* check_program(ast)  -- the static Core Slime checker.  Returns ok/errors.
* run_concrete(ast)   -- an operational interpreter that only raises a fault
                         when a stale view is actually read.  It ignores the
                         static storage/ownership rules, so an accepted unsafe
                         program faults here.
* check_with_mutant(ast, mutant) -- failing controls that disable one rule.

The AST is a list of statement dictionaries produced by translate.py.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Iterable


# ---------------------------------------------------------------------------
# Values and state
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class OwnedVal:
    region: str


@dataclass(frozen=True)
class ViewVal:
    sources: frozenset[tuple[str, int]]


@dataclass(frozen=True)
class MovedVal:
    where: str


@dataclass(frozen=True)
class ScalarVal:
    kind: str = "scalar"


@dataclass
class Region:
    name: str
    kind: str
    alive: bool = True
    epoch: int = 0
    # Views stored somewhere inside this container: (source region, epoch).
    stored: set[tuple[str, int]] = field(default_factory=set)
    # Owned regions moved into this container (for example Vec<String>).
    children: list[str] = field(default_factory=list)


@dataclass
class State:
    env: dict[str, Any] = field(default_factory=dict)
    regions: dict[str, Region] = field(default_factory=dict)
    auto: int = 0

    def clone(self) -> "State":
        env = {k: v for k, v in self.env.items()}
        regions = {
            k: Region(
                name=r.name,
                kind=r.kind,
                alive=r.alive,
                epoch=r.epoch,
                stored=set(r.stored),
                children=list(r.children),
            )
            for k, r in self.regions.items()
        }
        return State(env=env, regions=regions, auto=self.auto)


class Reject(Exception):
    def __init__(self, code: str, message: str, step: int | None = None):
        super().__init__(message)
        self.code = code
        self.message = message
        self.step = step


class ConcreteFault(Exception):
    def __init__(self, code: str, message: str, step: int | None = None):
        super().__init__(message)
        self.code = code
        self.message = message
        self.step = step


MUTANT_RULES = {
    "none": set(),
    # Forgetting the R03 storage rule: a view stored in insert/index/entry
    # does not extend its source loan to the receiver.
    "no_store_transfer": {"no_store_transfer"},
    # Forgetting to invalidate old views when an owner is mutated.
    "no_mutate_invalidation": {"no_mutate_invalidation"},
    # Forgetting that moving an owner transfers its buffer away from the old
    # binding/view contract.
    "no_move_invalidation": {"no_move_invalidation"},
    # Forgetting to kill owned children when a collection is cleared.
    "no_clear_children": {"no_clear_children"},
}


# ---------------------------------------------------------------------------
# Shared AST helpers
# ---------------------------------------------------------------------------


def fresh_region(state: State, hint: str, kind: str) -> str:
    state.auto += 1
    name = f"{hint}#{state.auto}"
    state.regions[name] = Region(name=name, kind=kind)
    return name


def kill_region(state: State, rid: str, mutant: set[str]) -> None:
    region = state.regions.get(rid)
    if region is None or not region.alive:
        return
    region.alive = False
    region.epoch += 1
    if "no_clear_children" not in mutant:
        for child in list(region.children):
            kill_region(state, child, mutant)
        region.children.clear()
    region.stored.clear()


def mutate_region(state: State, rid: str, kind: str, mutant: set[str]) -> None:
    region = state.regions.get(rid)
    if region is None or not region.alive:
        raise Reject("E05_MUTATE_DEAD", f"mutation of dead owner `{rid}`")
    if kind in ("clear", "push_str", "replace", "grow", "shrink"):
        if "no_mutate_invalidation" not in mutant:
            region.epoch += 1
        return
    if kind in ("clear_collection", "remove", "pop"):
        if "no_mutate_invalidation" not in mutant:
            region.epoch += 1
        if "no_clear_children" not in mutant:
            for child in list(region.children):
                kill_region(state, child, mutant)
            region.children.clear()
        region.stored.clear()
        return
    raise Reject("E05_UNKNOWN_MUTATION", f"unknown mutation kind `{kind}`")


def validate_source(state: State, rid: str, epoch: int, at_use: bool = True) -> None:
    region = state.regions.get(rid)
    if at_use:
        if region is None or not region.alive:
            raise Reject(
                "E05_STALE_VIEW",
                f"view reads freed/dropped owner `{rid}`",
            )
        if region.epoch != epoch:
            raise Reject(
                "E05_STALE_VIEW",
                f"view of `{rid}` created at generation {epoch} used at {region.epoch}",
            )
    else:
        if region is None or not region.alive or region.epoch != epoch:
            raise Reject("E05_STALE_VIEW", f"source `{rid}@{epoch}` is not live")


def check_view_valid(st: State, sources: Iterable[tuple[str, int]]) -> None:
    for rid, epoch in sources:
        validate_source(st, rid, epoch)


# ---------------------------------------------------------------------------
# Static Core Slime checker
# ---------------------------------------------------------------------------


class Checker:
    def __init__(self, statements: list[dict], mutant: str = "none"):
        self.state = State()
        self.statements = statements
        self.mutant = MUTANT_RULES[mutant]
        self.step = 0
        self.trace: list[dict] = []
        self.current = 0

    # -- expression evaluator -------------------------------------------------

    def eval_expr(self, state: State, expr: dict) -> Any:
        k = expr["e"]
        if k == "static":
            return ViewVal(frozenset())
        if k == "scalar":
            return ScalarVal(expr.get("kind", "scalar"))
        if k == "new":
            rid = fresh_region(state, expr.get("hint", "owner"), expr["kind"])
            return OwnedVal(rid)
        if k == "borrow":
            return self.eval_borrow(state, expr["place"])
        if k == "element":
            return self.eval_element(state, expr["place"])
        if k == "move":
            return self.eval_move(state, expr["place"])
        if k == "sliceviews":
            src = self.eval_borrow(state, expr["place"])
            if not isinstance(src, ViewVal):
                raise Reject("E05_TYPE", "split/lines source is not borrowable")
            rid = fresh_region(state, "split", "viewvec")
            state.regions[rid].stored |= set(src.sources)
            return OwnedVal(rid)
        if k in ("if", "loopbreak", "block"):
            if k == "loopbreak":
                return self.eval_expr(state, expr["expr"])
            then_state = state.clone()
            else_state = state.clone()
            then_val = self.eval_expr(then_state, expr["then"])
            else_val = self.eval_expr(else_state, expr["else"])
            merged = join_states(then_state, else_state, self.mutant, source="expr")
            state.env, state.regions, state.auto = merged.env, merged.regions, merged.auto
            return join_values(then_val, else_val)
        if k == "place":
            return self.eval_borrow(state, expr["place"])
        raise Reject("E05_UNKNOWN_EXPR", f"unknown expression `{k}`")

    def eval_borrow(self, state: State, place: str) -> ViewVal:
        binding = state.env.get(place)
        if binding is None:
            raise Reject("E05_UNDEFINED", f"undefined variable `{place}`")
        if isinstance(binding, OwnedVal):
            region = state.regions.get(binding.region)
            if region is None or not region.alive:
                raise Reject("E05_USE_AFTER_FREE", f"owner `{place}` is no longer alive")
            return ViewVal(frozenset({(binding.region, region.epoch)}))
        if isinstance(binding, ViewVal):
            check_view_valid(state, binding.sources)
            return binding
        if isinstance(binding, MovedVal):
            raise Reject("E05_USE_AFTER_MOVE", f"`{place}` was moved at {binding.where}")
        if isinstance(binding, ScalarVal):
            return ViewVal(frozenset())
        raise Reject("E05_TYPE", f"cannot borrow `{place}`")

    def eval_element(self, state: State, place: str) -> ViewVal:
        binding = state.env.get(place)
        if binding is None:
            raise Reject("E05_UNDEFINED", f"undefined container `{place}`")
        if isinstance(binding, MovedVal):
            raise Reject("E05_USE_AFTER_MOVE", f"`{place}` was moved at {binding.where}")
        if not isinstance(binding, OwnedVal):
            raise Reject("E05_TYPE", f"`{place}` is not an owned container")
        region = state.regions.get(binding.region)
        if region is None or not region.alive:
            raise Reject("E05_USE_AFTER_FREE", f"container `{place}` is dead")
        for source in region.stored:
            validate_source(state, source[0], source[1])
        return ViewVal(frozenset(region.stored))

    def eval_move(self, state: State, place: str) -> OwnedVal:
        binding = state.env.get(place)
        if binding is None:
            raise Reject("E05_UNDEFINED", f"undefined variable `{place}`")
        if isinstance(binding, MovedVal):
            raise Reject("E05_USE_AFTER_MOVE", f"`{place}` was already moved at {binding.where}")
        if not isinstance(binding, OwnedVal):
            raise Reject("E05_TYPE", f"`{place}` is not an owned value")
        region = state.regions.get(binding.region)
        if region is None or not region.alive:
            raise Reject("E05_USE_AFTER_FREE", f"owner `{place}` is dead")
        state.env[place] = MovedVal(f"step {self.step}")
        if "no_move_invalidation" not in self.mutant:
            region.epoch += 1
        return binding

    # -- statements -----------------------------------------------------------

    def run_block(self, state: State, statements: list[dict]) -> None:
        for stmt in statements:
            self.step += 1
            self.current = self.step
            self.run_stmt(state, stmt)

    def run_stmt(self, state: State, stmt: dict) -> None:
        op = stmt["op"]
        if op == "alloc":
            rid = stmt["name"]
            if rid in state.regions:
                state.auto += 1
                rid = f"{rid}#{state.auto}"
                stmt["_last_region"] = rid
            state.regions[rid] = Region(name=rid, kind=stmt["kind"])
            state.env[stmt["name"]] = OwnedVal(rid)
            return
        if op == "let":
            value = self.eval_expr(state, stmt["expr"])
            state.env[stmt["name"]] = unwrap_value(value)
            return
        if op == "rebind":
            value = self.eval_expr(state, stmt["expr"])
            old = state.env.get(stmt["name"])
            if isinstance(old, OwnedVal) and not isinstance(value, OwnedVal):
                kill_region(state, old.region, self.mutant)
            state.env[stmt["name"]] = unwrap_value(value)
            return
        if op == "assign":
            # RHS is evaluated before the previous loan/owner is retired.
            value = self.eval_expr(state, stmt["expr"])
            old = state.env.get(stmt["name"])
            if isinstance(old, OwnedVal):
                kill_region(state, old.region, self.mutant)
            state.env[stmt["name"]] = unwrap_value(value)
            return
        if op == "store":
            self.eval_store(state, stmt["container"], stmt["expr"])
            return
        if op == "mutate":
            self.eval_mutate(state, stmt["name"], stmt.get("kind", "clear"))
            return
        if op == "use":
            value = self.eval_expr(state, stmt["expr"])
            if isinstance(value, ViewVal):
                check_view_valid(state, value.sources)
            return
        if op == "if":
            then_state = state.clone()
            else_state = state.clone()
            self.run_block(then_state, stmt["then"])
            self.run_block(else_state, stmt.get("else", []))
            merged = join_states(then_state, else_state, self.mutant, source="stmt")
            state.env, state.regions, state.auto = merged.env, merged.regions, merged.auto
            return
        if op == "loop":
            entry = state.clone()
            body_state = state.clone()
            self.run_block(body_state, stmt["body"])
            merged = join_states(entry, body_state, self.mutant, source="loop")
            state.env, state.regions, state.auto = merged.env, merged.regions, merged.auto
            return
        if op == "noop":
            return
        raise Reject("E05_UNKNOWN_STMT", f"unknown statement `{op}`")

    def eval_store(self, state: State, container: str, value_expr: dict) -> None:
        binding = state.env.get(container)
        if binding is None:
            raise Reject("E05_UNDEFINED", f"undefined container `{container}`")
        if isinstance(binding, MovedVal):
            raise Reject("E05_USE_AFTER_MOVE", f"container `{container}` was moved at {binding.where}")
        if not isinstance(binding, OwnedVal):
            raise Reject("E05_TYPE", f"`{container}` is not an owned container")
        region = state.regions.get(binding.region)
        if region is None or not region.alive:
            raise Reject("E05_USE_AFTER_FREE", f"container `{container}` is dead")
        value = self.eval_expr(state, value_expr)
        if isinstance(value, ViewVal):
            check_view_valid(state, value.sources)
            if "no_store_transfer" not in self.mutant:
                region.stored |= set(value.sources)
            return
        if isinstance(value, OwnedVal):
            child = state.regions.get(value.region)
            if child is None or not child.alive:
                raise Reject("E05_USE_AFTER_FREE", "stored owner is dead")
            if value.region not in region.children:
                region.children.append(value.region)
            # A nested collection can itself carry stored views.  Propagate
            # them to the outer receiver so reads through it stay protected.
            if "no_store_transfer" not in self.mutant:
                region.stored |= set(child.stored)
            return
        # Scalars and static literals carry no loan.

    def eval_mutate(self, state: State, place: str, kind: str) -> None:
        binding = state.env.get(place)
        if binding is None:
            raise Reject("E05_UNDEFINED", f"undefined variable `{place}`")
        if isinstance(binding, MovedVal):
            raise Reject("E05_MUTATE_DEAD", f"`{place}` was moved at {binding.where}")
        if not isinstance(binding, OwnedVal):
            raise Reject("E05_TYPE", f"`{place}` is not an owned value")
        mutate_region(state, binding.region, kind, self.mutant)

    def check(self) -> dict:
        try:
            self.run_block(self.state, self.statements)
        except Reject as err:
            return {
                "accepted": False,
                "errors": [
                    {
                        "code": err.code,
                        "message": err.message,
                        "step": err.step if err.step is not None else self.current,
                    }
                ],
                "steps": self.current,
            }
        return {"accepted": True, "errors": [], "steps": self.current}


def unwrap_value(value: Any) -> Any:
    if isinstance(value, ViewVal):
        return value
    if isinstance(value, OwnedVal):
        return value
    if isinstance(value, ScalarVal):
        return value
    return value


def join_values(a: Any, b: Any) -> Any:
    if isinstance(a, ViewVal) and isinstance(b, ViewVal):
        return ViewVal(a.sources | b.sources)
    if isinstance(a, OwnedVal) and isinstance(b, OwnedVal):
        if a.region == b.region:
            return a
        raise Reject("E05_BRANCH_OWNER", "branches yield different owners")
    if isinstance(a, ScalarVal) and isinstance(b, ScalarVal):
        return ScalarVal()
    raise Reject("E05_BRANCH_TYPE", "branches yield incompatible values")


def join_bindings(a: Any, b: Any) -> Any:
    if a is None or b is None:
        return a if b is None else b
    if isinstance(a, MovedVal) or isinstance(b, MovedVal):
        return MovedVal("a branch moved this value")
    if isinstance(a, ViewVal) and isinstance(b, ViewVal):
        return ViewVal(a.sources | b.sources)
    if isinstance(a, OwnedVal) and isinstance(b, OwnedVal):
        if a.region == b.region:
            return a
        return MovedVal("branch ownership differs")
    if isinstance(a, ScalarVal) or isinstance(b, ScalarVal):
        return ScalarVal()
    return MovedVal("branch ownership differs")


def join_states(a: State, b: State, mutant: set[str], source: str) -> State:
    out = State(auto=max(a.auto, b.auto))
    all_regions = set(a.regions) | set(b.regions)
    for rid in all_regions:
        ra = a.regions.get(rid)
        rb = b.regions.get(rid)
        if ra is None and rb is not None:
            out.regions[rid] = Region(
                name=rb.name,
                kind=rb.kind,
                alive=rb.alive,
                epoch=rb.epoch,
                stored=set(rb.stored),
                children=list(rb.children),
            )
        elif rb is None and ra is not None:
            out.regions[rid] = Region(
                name=ra.name,
                kind=ra.kind,
                alive=ra.alive,
                epoch=ra.epoch,
                stored=set(ra.stored),
                children=list(ra.children),
            )
        elif ra is not None and rb is not None:
            out.regions[rid] = Region(
                name=ra.name,
                kind=ra.kind,
                alive=ra.alive and rb.alive,
                epoch=max(ra.epoch, rb.epoch),
                stored=set(ra.stored) | set(rb.stored),
                children=list(dict.fromkeys(ra.children + rb.children)),
            )
    all_vars = set(a.env) | set(b.env)
    for var in all_vars:
        va = a.env.get(var)
        vb = b.env.get(var)
        if var in a.env and var in b.env:
            out.env[var] = join_bindings(va, vb)
        elif var in a.env:
            out.env[var] = va
        else:
            out.env[var] = vb
    return out


def check_program(statements: list[dict], mutant: str = "none") -> dict:
    return Checker(statements, mutant=mutant).check()


# ---------------------------------------------------------------------------
# Concrete interpreter: only faults when stale memory is actually read
# ---------------------------------------------------------------------------


class Concrete:
    def __init__(self, statements: list[dict]):
        self.state = State()
        self.statements = statements
        self.step = 0
        self.current = 0
        self.errors: list[dict] = []

    def eval_expr(self, state: State, expr: dict) -> Any:
        k = expr["e"]
        if k == "static":
            return ViewVal(frozenset())
        if k == "scalar":
            return ScalarVal()
        if k == "new":
            return OwnedVal(fresh_region(state, expr.get("hint", "owner"), expr["kind"]))
        if k == "borrow":
            return self.eval_borrow(state, expr["place"])
        if k == "element":
            return self.eval_element(state, expr["place"])
        if k == "move":
            binding = state.env.get(expr["place"])
            if not isinstance(binding, OwnedVal):
                raise ConcreteFault("CONCRETE_USE_AFTER_MOVE", f"move of non-owner `{expr['place']}`")
            state.env[expr["place"]] = MovedVal(f"step {self.step}")
            return binding
        if k == "sliceviews":
            src = self.eval_borrow(state, expr["place"])
            rid = fresh_region(state, "split", "viewvec")
            state.regions[rid].stored |= set(src.sources)
            return OwnedVal(rid)
        if k == "loopbreak":
            return self.eval_expr(state, expr["expr"])
        if k == "block":
            return self.eval_expr(state, expr["expr"])
        if k == "if":
            ts = state.clone()
            es = state.clone()
            tv = self.eval_expr(ts, expr["then"])
            ev = self.eval_expr(es, expr["else"])
            merged = join_states(ts, es, set(), source="concrete-expr")
            state.env, state.regions, state.auto = merged.env, merged.regions, merged.auto
            return join_values(tv, ev)
        if k == "place":
            return self.eval_borrow(state, expr["place"])
        raise ConcreteFault("CONCRETE_UNKNOWN_EXPR", f"unknown expr {k}")

    def eval_borrow(self, state: State, place: str) -> ViewVal:
        binding = state.env.get(place)
        if isinstance(binding, OwnedVal):
            region = state.regions[binding.region]
            if not region.alive:
                raise ConcreteFault("CONCRETE_USE_AFTER_FREE", f"owner `{place}` was freed")
            return ViewVal(frozenset({(binding.region, region.epoch)}))
        if isinstance(binding, ViewVal):
            self.validate(state, binding.sources)
            return binding
        if isinstance(binding, MovedVal):
            raise ConcreteFault("CONCRETE_USE_AFTER_MOVE", f"`{place}` moved at {binding.where}")
        raise ConcreteFault("CONCRETE_TYPE", f"cannot borrow `{place}`")

    def eval_element(self, state: State, place: str) -> ViewVal:
        binding = state.env.get(place)
        if not isinstance(binding, OwnedVal):
            raise ConcreteFault("CONCRETE_TYPE", f"`{place}` not a container")
        region = state.regions[binding.region]
        if not region.alive:
            raise ConcreteFault("CONCRETE_USE_AFTER_FREE", f"container `{place}` freed")
        self.validate(state, region.stored)
        return ViewVal(frozenset(region.stored))

    def validate(self, state: State, sources: Iterable[tuple[str, int]]) -> None:
        for rid, epoch in sources:
            region = state.regions.get(rid)
            if region is None or not region.alive:
                raise ConcreteFault("CONCRETE_USE_AFTER_FREE", f"view reads freed owner `{rid}`")
            if region.epoch != epoch:
                raise ConcreteFault(
                    "CONCRETE_VIEW_AFTER_MUTATION",
                    f"view of `{rid}` holds generation {epoch}, buffer is {region.epoch}",
                )

    def run_block(self, state: State, statements: list[dict]) -> None:
        for stmt in statements:
            self.step += 1
            self.current = self.step
            self.run_stmt(state, stmt)

    def run_stmt(self, state: State, stmt: dict) -> None:
        op = stmt["op"]
        if op == "alloc":
            rid = stmt["name"]
            if rid in state.regions:
                state.auto += 1
                rid = f"{rid}#{state.auto}"
            state.regions[rid] = Region(name=rid, kind=stmt["kind"])
            state.env[stmt["name"]] = OwnedVal(rid)
        elif op == "let":
            state.env[stmt["name"]] = unwrap_value(self.eval_expr(state, stmt["expr"]))
        elif op == "rebind":
            value = self.eval_expr(state, stmt["expr"])
            old = state.env.get(stmt["name"])
            if isinstance(old, OwnedVal) and not isinstance(value, OwnedVal):
                kill_region(state, old.region, set())
            state.env[stmt["name"]] = unwrap_value(value)
        elif op == "assign":
            value = self.eval_expr(state, stmt["expr"])
            old = state.env.get(stmt["name"])
            if isinstance(old, OwnedVal):
                kill_region(state, old.region, set())
            state.env[stmt["name"]] = unwrap_value(value)
        elif op == "store":
            binding = state.env[stmt["container"]]
            if not isinstance(binding, OwnedVal):
                raise ConcreteFault("CONCRETE_TYPE", "store into non-owner")
            region = state.regions[binding.region]
            value = self.eval_expr(state, stmt["expr"])
            if isinstance(value, ViewVal):
                self.validate(state, value.sources)
                region.stored |= set(value.sources)
            elif isinstance(value, OwnedVal):
                if value.region not in region.children:
                    region.children.append(value.region)
                region.stored |= set(state.regions[value.region].stored)
        elif op == "mutate":
            binding = state.env[stmt["name"]]
            if not isinstance(binding, OwnedVal):
                raise ConcreteFault("CONCRETE_TYPE", f"mutate non-owner `{stmt['name']}`")
            mutate_region(state, binding.region, stmt.get("kind", "clear"), set())
        elif op == "use":
            value = self.eval_expr(state, stmt["expr"])
            if isinstance(value, ViewVal):
                self.validate(state, value.sources)
        elif op == "if":
            ts = state.clone()
            es = state.clone()
            self.run_block(ts, stmt["then"])
            self.run_block(es, stmt.get("else", []))
            merged = join_states(ts, es, set(), source="concrete-stmt")
            state.env, state.regions, state.auto = merged.env, merged.regions, merged.auto
        elif op == "loop":
            entry = state.clone()
            body = state.clone()
            self.run_block(body, stmt["body"])
            merged = join_states(entry, body, set(), source="concrete-loop")
            state.env, state.regions, state.auto = merged.env, merged.regions, merged.auto
        elif op == "noop":
            pass
        else:
            raise ConcreteFault("CONCRETE_UNKNOWN_STMT", f"unknown op {op}")

    def run(self) -> dict:
        try:
            self.run_block(self.state, self.statements)
        except ConcreteFault as err:
            return {
                "ok": False,
                "faults": [
                    {
                        "code": err.code,
                        "message": err.message,
                        "step": err.step if err.step is not None else self.current,
                    }
                ],
                "steps": self.current,
            }
        return {"ok": True, "faults": [], "steps": self.current}


def run_concrete(statements: list[dict]) -> dict:
    return Concrete(statements).run()


# ---------------------------------------------------------------------------
# Bounded exhaustion over small Core programs
# ---------------------------------------------------------------------------


def _all_programs(max_len: int) -> Iterable[list[dict]]:
    """Enumerate small straight-line Core programs over two owners.

    Operations cover allocation, view creation, storing views in containers,
    last-use reads, move, owner mutation, container clear, and rebind.  Branch
    and loop constructs are checked separately by the corpus; this search is
    a bounded sanity check of the sequential core.
    """
    ops: list[tuple[str, dict]] = [
        ("new_a", {"op": "alloc", "name": "a", "kind": "string"}),
        ("new_b", {"op": "alloc", "name": "b", "kind": "string"}),
        ("new_v", {"op": "alloc", "name": "v", "kind": "viewvec"}),
        ("view_a", {"op": "let", "name": "va", "expr": {"e": "borrow", "place": "a"}}),
        ("view_b", {"op": "let", "name": "vb", "expr": {"e": "borrow", "place": "b"}}),
        (
            "store_a",
            {"op": "store", "container": "v", "expr": {"e": "borrow", "place": "a"}},
        ),
        (
            "store_va",
            {"op": "store", "container": "v", "expr": {"e": "borrow", "place": "va"}},
        ),
        ("read_v", {"op": "use", "expr": {"e": "element", "place": "v"}}),
        ("read_va", {"op": "use", "expr": {"e": "borrow", "place": "va"}}),
        ("clear_a", {"op": "mutate", "name": "a", "kind": "clear"}),
        ("grow_a", {"op": "mutate", "name": "a", "kind": "push_str"}),
        ("clear_v", {"op": "mutate", "name": "v", "kind": "clear_collection"}),
        ("move_a", {"op": "let", "name": "aw", "expr": {"e": "move", "place": "a"}}),
        ("rebind_va", {"op": "rebind", "name": "va", "expr": {"e": "borrow", "place": "a"}}),
    ]
    # Only meaningful prefixes: an alloc must precede use.  Enumerate by
    # pre-fixing the three allocations in any order, then sequences of the
    # remaining 11 operations up to max_len total statements.
    allocs = [dict(ops[0][1]), dict(ops[1][1]), dict(ops[2][1])]
    tail_ops = [op for _, op in ops[3:]]
    yield from _extend(allocs, tail_ops, max_len)


def _extend(prefix: list[dict], tail_ops: list[dict], max_len: int):
    if len(prefix) >= 3:
        yield list(prefix)
    if len(prefix) == max_len:
        return
    for op in tail_ops:
        prefix.append(dict(op))
        yield from _extend(prefix, tail_ops, max_len)
        prefix.pop()


def bounded_exhaustion(max_len: int = 6) -> dict:
    total = 0
    accepted = 0
    rejected = 0
    accepted_with_concrete_fault = []
    rejected_without_concrete_fault = 0
    for prog in _all_programs(max_len):
        total += 1
        chk = check_program(prog)
        conc = run_concrete(prog)
        if chk["accepted"]:
            accepted += 1
            if not conc["ok"]:
                accepted_with_concrete_fault.append(
                    {"program": prog, "fault": conc["faults"][0]}
                )
        else:
            rejected += 1
            if conc["ok"]:
                rejected_without_concrete_fault += 1
    return {
        "max_len": max_len,
        "total_programs": total,
        "accepted": accepted,
        "rejected": rejected,
        "accepted_with_concrete_fault": len(accepted_with_concrete_fault),
        "examples": accepted_with_concrete_fault[:3],
        "rejected_but_concrete_ok": rejected_without_concrete_fault,
    }
