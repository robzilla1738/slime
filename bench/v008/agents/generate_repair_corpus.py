#!/usr/bin/env python3
"""Generate the frozen 70-task T09 repair corpus (combined with v007's 30 = 100 tasks).

Covers all 7 required T09 families (10 tasks each = 70 new distinct tasks):
  durability, effects, handles, device, cache, packages, performance.
"""
from __future__ import annotations

import hashlib
import json
import shutil
from pathlib import Path

HERE = Path(__file__).resolve().parent
CORPUS_DIR = HERE / "repair_corpus"
TASKS_DIR = CORPUS_DIR / "tasks"
MANIFEST_PATH = CORPUS_DIR / "manifest.json"


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def emit_task(tid: str, family: str, title: str, prompt: str, req_fns: list[str], allowed_uses: list[str], broken: str, wrong: str, fixed: str, verify: str) -> dict:
    tdir = TASKS_DIR / tid
    tdir.mkdir(parents=True, exist_ok=True)
    files = {
        "broken.slime": broken.strip() + "\n",
        "wrong.slime": wrong.strip() + "\n",
        "fixed.slime": fixed.strip() + "\n",
        "verify.slime": verify.strip() + "\n",
    }
    for name, body in files.items():
        (tdir / name).write_text(body, encoding="utf-8")
    meta = {
        "id": tid,
        "family": family,
        "title": title,
        "prompt": prompt,
        "required_pub_fns": req_fns,
        "allowed_uses": allowed_uses,
        "issue_sha256": sha256_bytes((prompt + "\n" + files["broken.slime"]).encode("utf-8")),
        "oracle_sha256": sha256_bytes(files["verify.slime"].encode("utf-8")),
    }
    (tdir / "task.json").write_text(json.dumps(meta, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return meta


def build_all() -> list[dict]:
    if TASKS_DIR.exists():
        shutil.rmtree(TASKS_DIR)
    TASKS_DIR.mkdir(parents=True, exist_ok=True)
    metas: list[dict] = []

    # 1. durability (10 tasks): idempotency, balance conservation, debit bounds, sequence advance, rollback
    for i in range(1, 11):
        price = 100 * i + 25
        stock = 5 + i
        q1 = 1 + (i % 3)
        q2 = 2 + (i % 2)
        if i % 2 == 1:
            metas.append(emit_task(
                f"t09_dur_{i:02d}", "durability",
                f"Idempotent ledger debit #{i} (price {price})",
                f"Ensure debit_once only debits stock and adds amount when req_id != last_req_id and qty <= stock; replay returns 0 without mutating stock or ledger.",
                ["debit_once"], [],
                f"""@copy
pub struct Ledger {{ pub stock: u32, pub ledger: u64, pub last_req_id: u64 }}
@no_alloc
pub fn debit_once(mut l: Ledger, req_id: u64, qty: u32) -> u64 {{
    if qty == 0u32 || qty > l.stock {{ return 0u64 }}
    l.stock = l.stock - qty
    let amt = qty.to_u64() * {price}u64
    l.ledger = l.ledger + amt
    l.last_req_id = req_id
    amt
}}""",
                f"""@copy
pub struct Ledger {{ pub stock: u32, pub ledger: u64, pub last_req_id: u64 }}
@no_alloc
pub fn debit_once(mut l: Ledger, req_id: u64, qty: u32) -> u64 {{
    if qty == 0u32 || qty > l.stock || req_id == l.last_req_id {{
        l.last_req_id = req_id
        return {price}u64
    }}
    l.stock = l.stock - qty
    let amt = qty.to_u64() * {price}u64
    l.ledger = l.ledger + amt
    l.last_req_id = req_id
    amt
}}""",
                f"""@copy
pub struct Ledger {{ pub stock: u32, pub ledger: u64, pub last_req_id: u64 }}
@no_alloc
pub fn debit_once(mut l: Ledger, req_id: u64, qty: u32) -> u64 {{
    if req_id != 0u64 && req_id == l.last_req_id {{ return 0u64 }}
    if qty == 0u32 || qty > l.stock {{ return 0u64 }}
    l.stock = l.stock - qty
    let amt = qty.to_u64() * {price}u64
    l.ledger = l.ledger + amt
    l.last_req_id = req_id
    amt
}}""",
                f"""test "t09_dur_{i:02d}" {{
    let mut l = Ledger {{ stock: {stock}u32, ledger: 0u64, last_req_id: 0u64 }}
    let a = debit_once(mut l, {i}u64, {q1}u32)
    assert a == {q1 * price}u64
    assert l.stock == {stock - q1}u32 && l.ledger == {q1 * price}u64
    let r = debit_once(mut l, {i}u64, {q1}u32)
    assert r == 0u64 && l.stock == {stock - q1}u32 && l.ledger == {q1 * price}u64
    let over = debit_once(mut l, {i + 100}u64, {stock + 5}u32)
    assert over == 0u64 && l.stock == {stock - q1}u32
}}""",
            ))
        else:
            cap = 1000 * i
            metas.append(emit_task(
                f"t09_dur_{i:02d}", "durability",
                f"WAL sequence monotonic commit #{i} (cap {cap})",
                f"Advance durable_seq by 1 only when uncommitted > 0 and durable_seq + uncommitted <= {cap}; reject overflow without mutating durable_seq.",
                ["wal_commit"], [],
                f"""@copy
pub struct WalState {{ pub durable_seq: u64, pub pending: u64 }}
@no_alloc
pub fn wal_commit(mut w: WalState, batch: u64) -> bool {{
    w.durable_seq = w.durable_seq + batch
    w.pending = 0u64
    true
}}""",
                f"""@copy
pub struct WalState {{ pub durable_seq: u64, pub pending: u64 }}
@no_alloc
pub fn wal_commit(mut w: WalState, batch: u64) -> bool {{
    if batch == 0u64 {{ return false }}
    if batch > {cap}u64 {{ return false }}
    w.durable_seq = w.durable_seq + batch
    w.pending = 0u64
    true
}}""",
                f"""@copy
pub struct WalState {{ pub durable_seq: u64, pub pending: u64 }}
@no_alloc
pub fn wal_commit(mut w: WalState, batch: u64) -> bool {{
    if batch == 0u64 || w.durable_seq > {cap}u64 || batch > {cap}u64 - w.durable_seq {{
        return false
    }}
    w.durable_seq = w.durable_seq + batch
    w.pending = 0u64
    true
}}""",
                f"""test "t09_dur_{i:02d}" {{
    let mut w = WalState {{ durable_seq: {cap - q2}u64, pending: {q2}u64 }}
    assert !wal_commit(mut w, 0u64)
    assert !wal_commit(mut w, {q2 + 1}u64)
    assert w.durable_seq == {cap - q2}u64 && w.pending == {q2}u64
    assert wal_commit(mut w, {q2}u64)
    assert w.durable_seq == {cap}u64 && w.pending == 0u64
}}""",
            ))

    # 2. effects (10 tasks): lexical Clock.Fixed scope restoration and explicit capability boundaries
    for i in range(1, 11):
        outer = float(i) * 0.5
        inner = float(i) * 0.25
        expected = outer + inner + outer
        metas.append(emit_task(
            f"t09_eff_{i:02d}", "effects",
            f"Scoped Clock.Fixed restore #{i}",
            f"Supply Clock.Fixed({outer:.2f}f32) around outer reads and inner Clock.Fixed({inner:.2f}f32), returning outer + inner + restored_outer without leaking Clock on the public function.",
            [f"step_sum_{i}"], [],
            f"""fn read_delta() -> f32 {{ Clock.delta_secs() }}
pub fn step_sum_{i}() -> f32 {{
    let a = read_delta()
    let b = read_delta()
    a + b + read_delta()
}}""",
            f"""fn read_delta() -> f32 {{ Clock.delta_secs() }}
pub fn step_sum_{i}() -> f32 {{
    with {{ Clock.Fixed(dt: {outer:.2f}f32) }} {{
        let a = read_delta()
        let b = read_delta()
        a + b + read_delta()
    }}
}}""",
            f"""fn read_delta() -> f32 {{ Clock.delta_secs() }}
pub fn step_sum_{i}() -> f32 {{
    with {{ Clock.Fixed(dt: {outer:.2f}f32) }} {{
        let a = read_delta()
        let b = with {{ Clock.Fixed(dt: {inner:.2f}f32) }} {{ read_delta() }}
        let c = read_delta()
        a + b + c
    }}
}}""",
            f"""test "t09_eff_{i:02d}" {{
    assert step_sum_{i}() == {expected:.2f}f32
}}""",
        ))

    # 3. handles (10 tasks): @linear must-consume resource tokens on every branch
    for i in range(1, 11):
        limit = 10 * i + 4
        metas.append(emit_task(
            f"t09_hdl_{i:02d}", "handles",
            f"Linear handle consumed on error path #{i}",
            f"Consume the @linear Lease_{i} via release(take tok) when size > {limit}, or commit(take tok) otherwise; never leak the token.",
            [f"use_lease_{i}"], [],
            f"""@linear
pub struct Lease_{i} {{ pub code: u32 }}
impl Lease_{i} {{
    @no_alloc pub fn commit(take self) -> u32 {{ let Lease_{i} {{ code }} = self; code }}
    @no_alloc pub fn release(take self) -> u32 {{ let Lease_{i} {{ code: _ }} = self; 0u32 }}
}}
@no_alloc
pub fn use_lease_{i}(take tok: Lease_{i}, size: u32) -> Result<u32, u32> {{
    if size > {limit}u32 {{
        return Err(1u32)
    }}
    Ok(tok.commit())
}}""",
            f"""@linear
pub struct Lease_{i} {{ pub code: u32 }}
impl Lease_{i} {{
    @no_alloc pub fn commit(take self) -> u32 {{ let Lease_{i} {{ code }} = self; code }}
    @no_alloc pub fn release(take self) -> u32 {{ let Lease_{i} {{ code: _ }} = self; 0u32 }}
}}
@no_alloc
pub fn use_lease_{i}(take tok: Lease_{i}, size: u32) -> Result<u32, u32> {{
    if size > {limit}u32 {{
        return Ok(tok.commit())
    }}
    Ok(tok.commit())
}}""",
            f"""@linear
pub struct Lease_{i} {{ pub code: u32 }}
impl Lease_{i} {{
    @no_alloc pub fn commit(take self) -> u32 {{ let Lease_{i} {{ code }} = self; code }}
    @no_alloc pub fn release(take self) -> u32 {{ let Lease_{i} {{ code: _ }} = self; 0u32 }}
}}
@no_alloc
pub fn use_lease_{i}(take tok: Lease_{i}, size: u32) -> Result<u32, u32> {{
    if size > {limit}u32 {{
        let _ = tok.release()
        return Err(1u32)
    }}
    Ok(tok.commit())
}}""",
            f"""test "t09_hdl_{i:02d}" {{
    assert use_lease_{i}(take Lease_{i} {{ code: {i + 5}u32 }}, {limit}u32) == Ok({i + 5}u32)
    assert use_lease_{i}(take Lease_{i} {{ code: {i + 5}u32 }}, {limit + 1}u32) == Err(1u32)
}}""",
        ))

    # 4. device (10 tasks): alignment, workgroup ceiling, buffer stride, tail guard
    for i in range(1, 11):
        wg = [16, 32, 64, 128, 256][i % 5]
        stride = 16 if i % 2 == 1 else 32
        n_ok = wg * 2 + 1
        exp_groups = (n_ok + wg - 1) // wg
        metas.append(emit_task(
            f"t09_dev_{i:02d}", "device",
            f"GPU dispatch & aligned buffer guard #{i} (wg={wg}, stride={stride})",
            f"Return ceil(n / {wg}) groups when n > 0 and byte_cap >= n * {stride} (overflow-safe), else 0.",
            [f"dispatch_groups_{i}"], [],
            f"""@no_alloc
pub fn dispatch_groups_{i}(n: u32, byte_cap: u32) -> u32 {{
    if byte_cap < n * {stride}u32 {{ return 0u32 }}
    n / {wg}u32
}}""",
            f"""@no_alloc
pub fn dispatch_groups_{i}(n: u32, byte_cap: u32) -> u32 {{
    if n == 0u32 || byte_cap < n * {stride}u32 {{ return 0u32 }}
    n / {wg}u32 + 1u32
}}""",
            f"""@no_alloc
pub fn dispatch_groups_{i}(n: u32, byte_cap: u32) -> u32 {{
    if n == 0u32 || n > byte_cap / {stride}u32 {{ return 0u32 }}
    (n - 1u32) / {wg}u32 + 1u32
}}""",
            f"""test "t09_dev_{i:02d}" {{
    assert dispatch_groups_{i}(0u32, 1024u32) == 0u32
    assert dispatch_groups_{i}({wg}u32, {wg * stride}u32) == 1u32
    assert dispatch_groups_{i}({n_ok}u32, {n_ok * stride}u32) == {exp_groups}u32
    assert dispatch_groups_{i}({n_ok}u32, {n_ok * stride - 1}u32) == 0u32
}}""",
        ))

    # 5. cache (10 tasks): cache key invalidation on version/epoch bump & TTL expiration
    for i in range(1, 11):
        ttl = 50 * i
        metas.append(emit_task(
            f"t09_cac_{i:02d}", "cache",
            f"Cache validity epoch & TTL guard #{i} (ttl={ttl})",
            f"Return true from cache_hit_{i} iff entry_ver == cur_ver, entry_layout == cur_layout, now_ms >= stored_ms, and (now_ms - stored_ms) < {ttl}.",
            [f"cache_hit_{i}"], [],
            f"""@no_alloc
pub fn cache_hit_{i}(entry_ver: u32, cur_ver: u32, entry_layout: u32, cur_layout: u32, stored_ms: u64, now_ms: u64) -> bool {{
    entry_ver == cur_ver && now_ms - stored_ms < {ttl}u64
}}""",
            f"""@no_alloc
pub fn cache_hit_{i}(entry_ver: u32, cur_ver: u32, entry_layout: u32, cur_layout: u32, stored_ms: u64, now_ms: u64) -> bool {{
    entry_ver == cur_ver && entry_layout == cur_layout && now_ms >= stored_ms && now_ms - stored_ms <= {ttl}u64
}}""",
            f"""@no_alloc
pub fn cache_hit_{i}(entry_ver: u32, cur_ver: u32, entry_layout: u32, cur_layout: u32, stored_ms: u64, now_ms: u64) -> bool {{
    entry_ver == cur_ver && entry_layout == cur_layout && now_ms >= stored_ms && now_ms - stored_ms < {ttl}u64
}}""",
            f"""test "t09_cac_{i:02d}" {{
    assert cache_hit_{i}({i}u32, {i}u32, 2u32, 2u32, 100u64, {100 + ttl - 1}u64)
    assert !cache_hit_{i}({i}u32, {i}u32, 2u32, 2u32, 100u64, {100 + ttl}u64)
    assert !cache_hit_{i}({i}u32, {i}u32, 1u32, 2u32, 100u64, 101u64)
    assert !cache_hit_{i}({i}u32, {i + 1}u32, 2u32, 2u32, 100u64, 101u64)
    assert !cache_hit_{i}({i}u32, {i}u32, 2u32, 2u32, 200u64, 150u64)
}}""",
        ))

    # 6. packages (10 tasks): semver compatibility and checksum verification
    for i in range(1, 11):
        req_maj = i
        req_min = i % 4
        metas.append(emit_task(
            f"t09_pkg_{i:02d}", "packages",
            f"Semver compatibility check #{i} (v{req_maj}.{req_min})",
            f"Return true from compat_{i}(cand_maj, cand_min, cand_patch, req_patch) iff cand_maj == {req_maj} and (cand_min > {req_min} or (cand_min == {req_min} and cand_patch >= req_patch)).",
            [f"compat_{i}"], [],
            f"""@no_alloc
pub fn compat_{i}(cand_maj: u32, cand_min: u32, cand_patch: u32, req_patch: u32) -> bool {{
    cand_maj >= {req_maj}u32 && cand_min >= {req_min}u32 && cand_patch >= req_patch
}}""",
            f"""@no_alloc
pub fn compat_{i}(cand_maj: u32, cand_min: u32, cand_patch: u32, req_patch: u32) -> bool {{
    cand_maj == {req_maj}u32 && cand_min >= {req_min}u32 && cand_patch >= req_patch
}}""",
            f"""@no_alloc
pub fn compat_{i}(cand_maj: u32, cand_min: u32, cand_patch: u32, req_patch: u32) -> bool {{
    if cand_maj != {req_maj}u32 {{ return false }}
    if cand_min > {req_min}u32 {{ return true }}
    cand_min == {req_min}u32 && cand_patch >= req_patch
}}""",
            f"""test "t09_pkg_{i:02d}" {{
    assert compat_{i}({req_maj}u32, {req_min}u32, 5u32, 5u32)
    assert compat_{i}({req_maj}u32, {req_min + 1}u32, 0u32, 9u32)
    assert !compat_{i}({req_maj}u32, {req_min}u32, 4u32, 5u32)
    assert !compat_{i}({req_maj + 1}u32, {req_min + 1}u32, 9u32, 0u32)
}}""",
        ))

    # 7. performance (10 tasks): overflow-safe midpoint / clamp / prefix sum / early-exit budget
    for i in range(1, 11):
        target_cap = 1000 * i
        metas.append(emit_task(
            f"t09_prf_{i:02d}", "performance",
            f"Overflow-safe bounded accumulator #{i} (limit={target_cap})",
            f"Sum elements of xs stopping early once total >= {target_cap} (capping at {target_cap}, never overflowing u64), returning the bounded sum.",
            [f"bounded_sum_{i}"], [],
            f"""@no_alloc
pub fn bounded_sum_{i}(xs: [u64]) -> u64 {{
    let mut acc = 0u64
    for x in xs {{
        acc = acc + x
    }}
    acc
}}""",
            f"""@no_alloc
pub fn bounded_sum_{i}(xs: [u64]) -> u64 {{
    let mut acc = 0u64
    for x in xs {{
        if acc + x >= {target_cap}u64 {{ return {target_cap}u64 }}
        acc = acc + x
    }}
    acc
}}""",
            f"""@no_alloc
pub fn bounded_sum_{i}(xs: [u64]) -> u64 {{
    let mut acc = 0u64
    for x in xs {{
        if x >= {target_cap}u64 - acc {{ return {target_cap}u64 }}
        acc = acc + x
    }}
    acc
}}""",
            f"""test "t09_prf_{i:02d}" {{
    assert bounded_sum_{i}([]) == 0u64
    assert bounded_sum_{i}([10u64, 20u64]) == 30u64
    assert bounded_sum_{i}([{target_cap - 5}u64, 10u64, 99u64]) == {target_cap}u64
    assert bounded_sum_{i}([1u64, 18446744073709551615u64]) == {target_cap}u64
}}""",
        ))

    files_map = {}
    for p in sorted(TASKS_DIR.rglob("*")):
        if p.is_file():
            files_map[str(p.relative_to(CORPUS_DIR))] = sha256_bytes(p.read_bytes())

    manifest = {
        "version": 1,
        "count": len(metas),
        "families": sorted({m["family"] for m in metas}),
        "v007_companion_count": 30,
        "combined_total": len(metas) + 30,
        "files": files_map,
    }
    MANIFEST_PATH.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return metas


if __name__ == "__main__":
    built = build_all()
    print(f"Generated {len(built)} T09 repair tasks (+30 v007 = {len(built) + 30} total)")
