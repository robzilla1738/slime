#!/usr/bin/env python3
"""Side A for contract 08: stamps sequence numbers and channel tickets on a task trace."""
import json
import sys

PARK_REASONS = {"chan_recv", "chan_send", "lock", "timer"}
WAKE_REASONS = {"chan_ready", "lock_ready", "timer"}


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def is_int(v):
    return isinstance(v, int) and not isinstance(v, bool)


def need_task(event, what):
    if not is_int(event.get("task")) or event["task"] < 1:
        fail("E_TASK_STRUCTURE", f"{what}: task must be a positive integer")


def need_chan(event, what):
    if not is_int(event.get("chan")) or event["chan"] < 1:
        fail("E_TASK_STRUCTURE", f"{what}: chan must be a positive integer")


def check_keys(event, keys, what):
    if not isinstance(event, dict) or sorted(event.keys()) != sorted(keys):
        fail("E_TASK_STRUCTURE", f"{what}: expected keys {', '.join(sorted(keys))}")


def main():
    try:
        data = json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_TASK_STRUCTURE", f"invalid input JSON: {exc}")
    check_keys(data, ["events", "max_children", "scope"], "input")
    scope = data["scope"]
    max_children = data["max_children"]
    if not is_int(scope) or scope < 1:
        fail("E_TASK_STRUCTURE", "scope must be a positive integer")
    if not is_int(max_children) or max_children < 1:
        fail("E_TASK_STRUCTURE", "max_children must be a positive integer")
    raw_events = data["events"]
    if not isinstance(raw_events, list) or not raw_events:
        fail("E_TASK_STRUCTURE", "events must be a non-empty list")

    send_ticket = {}
    recv_ticket = {}
    events = []
    for idx, raw in enumerate(raw_events):
        what = f"events[{idx}]"
        if not isinstance(raw, dict) or not isinstance(raw.get("kind"), str):
            fail("E_TASK_STRUCTURE", f"{what}: malformed event")
        kind = raw["kind"]
        event = {"kind": kind, "seq": idx + 1}
        if kind == "spawn":
            check_keys(raw, ["kind", "parent", "task"], what)
            need_task(raw, what)
            parent = raw["parent"]
            if parent is not None and (not is_int(parent) or parent < 1):
                fail("E_TASK_STRUCTURE", f"{what}: parent must be a positive id or null")
            event.update(task=raw["task"], parent=parent)
        elif kind == "admit":
            check_keys(raw, ["kind", "task"], what)
            need_task(raw, what)
            event["task"] = raw["task"]
        elif kind == "park":
            check_keys(raw, ["kind", "reason", "task"], what)
            need_task(raw, what)
            if raw["reason"] not in PARK_REASONS:
                fail("E_TASK_STRUCTURE", f"{what}: unknown park reason")
            event.update(task=raw["task"], reason=raw["reason"])
        elif kind == "wake":
            check_keys(raw, ["kind", "reason", "task"], what)
            need_task(raw, what)
            if raw["reason"] not in WAKE_REASONS:
                fail("E_TASK_STRUCTURE", f"{what}: unknown wake reason")
            event.update(task=raw["task"], reason=raw["reason"])
        elif kind in ("chan_send", "chan_recv"):
            check_keys(raw, ["chan", "kind", "task", "value"], what)
            need_task(raw, what)
            need_chan(raw, what)
            if not is_int(raw["value"]):
                fail("E_TASK_STRUCTURE", f"{what}: value must be an integer")
            counters = send_ticket if kind == "chan_send" else recv_ticket
            ticket = counters.get(raw["chan"], 0) + 1
            counters[raw["chan"]] = ticket
            event.update(task=raw["task"], chan=raw["chan"], value=raw["value"], ticket=ticket)
        elif kind == "chan_close":
            check_keys(raw, ["chan", "kind", "task"], what)
            need_task(raw, what)
            need_chan(raw, what)
            event.update(task=raw["task"], chan=raw["chan"])
        elif kind == "complete":
            check_keys(raw, ["kind", "result", "task"], what)
            need_task(raw, what)
            if not is_int(raw["result"]):
                fail("E_TASK_STRUCTURE", f"{what}: result must be an integer")
            event.update(task=raw["task"], result=raw["result"])
        elif kind == "trap":
            check_keys(raw, ["kind", "message", "task"], what)
            need_task(raw, what)
            if not isinstance(raw["message"], str):
                fail("E_TASK_STRUCTURE", f"{what}: message must be a string")
            event.update(task=raw["task"], message=raw["message"])
        elif kind in ("cancel", "scope_exit"):
            check_keys(raw, ["kind", "scope"], what)
            if not is_int(raw["scope"]) or raw["scope"] < 1:
                fail("E_TASK_STRUCTURE", f"{what}: scope must be a positive integer")
            event["scope"] = raw["scope"]
        else:
            fail("E_TASK_STRUCTURE", f"{what}: unknown event kind {kind!r}")
        events.append(event)

    payload = {"scope": scope, "max_children": max_children, "events": events}
    envelope = {"contract": "slime.tasks", "encoding": "json", "version": 1, "payload": payload}
    sys.stdout.buffer.write(canon(envelope))


if __name__ == "__main__":
    main()
