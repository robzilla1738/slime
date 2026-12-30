//! Axiomatic consistency predicates and data-race detection across SC, TSO, PSO, RC11, and ARMv8.

use std::collections::BTreeMap;

use super::model::{Event, EventKind, LocId, MemoryModel, MemoryOrder, INIT_TID};

/// Dense bitset-backed binary relation over `0..n`.
#[derive(Clone, Debug)]
pub(crate) struct Relation {
    n: usize,
    words: usize,
    bits: Vec<u64>,
}

impl Relation {
    pub(crate) fn new(n: usize) -> Self {
        let words = n.div_ceil(64);
        Self {
            n,
            words,
            bits: vec![0u64; n * words],
        }
    }

    #[inline]
    pub(crate) fn set(&mut self, from: usize, to: usize) {
        self.bits[from * self.words + (to / 64)] |= 1u64 << (to % 64);
    }

    #[inline]
    pub(crate) fn get(&self, from: usize, to: usize) -> bool {
        (self.bits[from * self.words + (to / 64)] & (1u64 << (to % 64))) != 0
    }

    pub(crate) fn union_with(&mut self, other: &Self) {
        for (dst, &src) in self.bits.iter_mut().zip(&other.bits) {
            *dst |= src;
        }
    }

    pub(crate) fn close_transitive(&mut self) {
        let n = self.n;
        let words = self.words;
        for k in 0..n {
            let k_word = k / 64;
            let k_bit = 1u64 << (k % 64);
            let k_row = k * words;
            for i in 0..n {
                let i_row = i * words;
                if (self.bits[i_row + k_word] & k_bit) != 0 {
                    for w in 0..words {
                        let add = self.bits[k_row + w];
                        self.bits[i_row + w] |= add;
                    }
                }
            }
        }
    }

    pub(crate) fn is_irreflexive(&self) -> bool {
        for i in 0..self.n {
            if self.get(i, i) {
                return false;
            }
        }
        true
    }

    pub(crate) fn is_acyclic(&self) -> bool {
        let mut closed = self.clone();
        closed.close_transitive();
        closed.is_irreflexive()
    }
}

/// Result of checking a concrete execution graph `(events, co_orders)` under `model`.
pub(crate) struct GraphVerdict {
    pub(crate) hb: Relation,
}

/// Checks `rf` integrity, `co` totality, RMW atomicity, and all memory-model axioms.
pub(crate) fn check_consistency(
    events: &[Event],
    co_orders: &[(LocId, Vec<usize>)],
    model: MemoryModel,
) -> Result<GraphVerdict, &'static str> {
    let n = events.len();
    for (idx, ev) in events.iter().enumerate() {
        if ev.id != idx {
            return Err("non-contiguous event id");
        }
        if ev.kind.is_read() {
            let Some(src_id) = ev.rf_from else {
                return Err("read event missing rf source");
            };
            let Some(src) = events.get(src_id) else {
                return Err("rf source out of bounds");
            };
            if !src.kind.is_write() || src.loc != ev.loc || src.write_val != ev.read_val {
                return Err("rf edge type/location/value mismatch");
            }
        } else if ev.rf_from.is_some() {
            return Err("non-read event carries rf source");
        }
    }

    // Map co orders by location and verify totality + init-first + RMW atomicity.
    let mut co_map: BTreeMap<LocId, &[usize]> = BTreeMap::new();
    for (loc, order) in co_orders {
        if co_map.insert(*loc, order.as_slice()).is_some() {
            return Err("duplicate co order for location");
        }
    }
    let mut expected_writes: BTreeMap<LocId, Vec<usize>> = BTreeMap::new();
    for ev in events {
        if ev.kind.is_write() {
            let loc = ev.loc.ok_or("write event missing location")?;
            expected_writes.entry(loc).or_default().push(ev.id);
        }
    }
    if expected_writes.len() != co_map.len() {
        return Err("co order location set mismatch");
    }

    let mut co = Relation::new(n);
    let mut co_pos = vec![0usize; n];
    for (loc, writes) in &expected_writes {
        let Some(&order) = co_map.get(loc) else {
            return Err("missing co order for location");
        };
        if order.len() != writes.len() {
            return Err("co order cardinality mismatch");
        }
        let mut seen = vec![false; n];
        for (pos, &wid) in order.iter().enumerate() {
            let Some(ev) = events.get(wid) else {
                return Err("co write id out of bounds");
            };
            if !ev.kind.is_write() || ev.loc != Some(*loc) || seen[wid] {
                return Err("invalid or duplicate write in co order");
            }
            if pos == 0 && ev.kind != EventKind::InitWrite {
                return Err("init write must lead co order");
            }
            if pos > 0 && ev.kind == EventKind::InitWrite {
                return Err("init write must appear only at index 0 in co order");
            }
            seen[wid] = true;
            co_pos[wid] = pos;
        }
        for i in 0..order.len() {
            for j in (i + 1)..order.len() {
                co.set(order[i], order[j]);
            }
        }
    }

    // RMW atomicity: no write lies strictly between rf_from[e] and e in co.
    for ev in events {
        if ev.kind.is_rmw() {
            let src = ev.rf_from.ok_or("rmw missing rf source")?;
            if co_pos[src] + 1 != co_pos[ev.id] {
                return Err("rmw atomicity violation");
            }
        }
    }

    // Build po, rf, rfe, fr.
    let mut po = Relation::new(n);
    let mut rf = Relation::new(n);
    let mut rfe = Relation::new(n);
    let mut fr = Relation::new(n);

    for i in 0..n {
        let a = &events[i];
        if a.kind == EventKind::InitWrite {
            for (j, b) in events.iter().enumerate() {
                if b.kind != EventKind::InitWrite {
                    po.set(i, j);
                }
            }
        } else {
            for (j, b) in events.iter().enumerate() {
                if b.tid == a.tid && a.po_idx < b.po_idx {
                    po.set(i, j);
                }
            }
        }
        if let Some(src) = a.rf_from {
            rf.set(src, i);
            if events[src].tid != a.tid {
                rfe.set(src, i);
            }
            if let Some(loc) = a.loc {
                if let Some(&order) = co_map.get(&loc) {
                    for &wid in &order[(co_pos[src] + 1)..] {
                        if wid != i {
                            fr.set(i, wid);
                        }
                    }
                }
            }
        }
    }

    match model {
        MemoryModel::Sc => {
            let mut g = po.clone();
            g.union_with(&rf);
            g.union_with(&co);
            g.union_with(&fr);
            g.close_transitive();
            if !g.is_irreflexive() {
                return Err("SC cycle");
            }
            Ok(GraphVerdict { hb: g })
        }
        MemoryModel::Tso => check_tso_or_pso(events, &po, &rf, &rfe, &co, &fr, false),
        MemoryModel::Pso => check_tso_or_pso(events, &po, &rf, &rfe, &co, &fr, true),
        MemoryModel::Rc11 => check_rc11_or_armv8(events, &po, &rf, &co, &fr, false),
        MemoryModel::ArmV8 => check_rc11_or_armv8(events, &po, &rf, &co, &fr, true),
    }
}

fn check_tso_or_pso(
    events: &[Event],
    po: &Relation,
    rf: &Relation,
    rfe: &Relation,
    co: &Relation,
    fr: &Relation,
    relax_ww: bool,
) -> Result<GraphVerdict, &'static str> {
    let n = events.len();
    // Per-location coherence (`sc-per-loc`).
    let mut po_loc = Relation::new(n);
    for i in 0..n {
        if events[i].loc.is_none() {
            continue;
        }
        for j in 0..n {
            if po.get(i, j) && events[i].loc == events[j].loc {
                po_loc.set(i, j);
            }
        }
    }
    let mut per_loc = po_loc;
    per_loc.union_with(rf);
    per_loc.union_with(co);
    per_loc.union_with(fr);
    if !per_loc.is_acyclic() {
        return Err("coherence violation (sc-per-loc)");
    }

    // Build global happens-before for TSO (or PSO when `relax_ww` is true).
    let mut ghb = rfe.clone();
    ghb.union_with(co);
    ghb.union_with(fr);

    for i in 0..n {
        let a = &events[i];
        if a.kind == EventKind::InitWrite {
            for j in 0..n {
                if po.get(i, j) {
                    ghb.set(i, j);
                }
            }
            continue;
        }
        for j in 0..n {
            if !po.get(i, j) {
                continue;
            }
            let b = &events[j];
            if a.kind == EventKind::Fence || b.kind == EventKind::Fence {
                if a.order == MemoryOrder::SeqCst || b.order == MemoryOrder::SeqCst {
                    ghb.set(i, j);
                    continue;
                }
                if relax_ww
                    && (a.order.is_release() || b.order.is_release())
                    && a.kind.is_write()
                    && b.kind.is_write()
                {
                    ghb.set(i, j);
                    continue;
                }
            }
            // Preserved if separated by an intervening fence (or SeqCst fence).
            let mut fenced = false;
            let mut rel_fenced = false;
            for (k, mid) in events.iter().enumerate() {
                if po.get(i, k) && po.get(k, j) && mid.kind == EventKind::Fence {
                    if mid.order == MemoryOrder::SeqCst {
                        fenced = true;
                        break;
                    }
                    if mid.order.is_release() {
                        rel_fenced = true;
                    }
                }
            }
            if fenced {
                ghb.set(i, j);
                continue;
            }
            // Hardware LOCK-prefixed RMWs and SeqCst stores drain the store buffer on TSO/PSO.
            if a.kind.is_rmw()
                || b.kind.is_rmw()
                || (!a.is_plain && a.kind.is_write() && a.order == MemoryOrder::SeqCst)
            {
                ghb.set(i, j);
                continue;
            }
            if a.kind.is_read() {
                // Read -> Read and Read -> Write are always preserved.
                ghb.set(i, j);
            } else if a.kind.is_write() && b.kind.is_write() {
                // TSO preserves W -> W; PSO preserves same-loc, Release/SeqCst store, or release-fenced W -> W.
                let same_loc = a.loc.is_some() && a.loc == b.loc;
                if !relax_ww || same_loc || b.order.is_release() || rel_fenced {
                    ghb.set(i, j);
                }
            }
        }
    }

    ghb.close_transitive();
    if !ghb.is_irreflexive() {
        return Err(if relax_ww { "PSO cycle" } else { "TSO cycle" });
    }
    Ok(GraphVerdict { hb: ghb })
}

fn check_rc11_or_armv8(
    events: &[Event],
    po: &Relation,
    rf: &Relation,
    co: &Relation,
    fr: &Relation,
    allow_indep_lb: bool,
) -> Result<GraphVerdict, &'static str> {
    let n = events.len();

    // 1. No out-of-thin-air: `po ∪ rf` acyclic (RC11) or `ppo ∪ rf` acyclic (ARMv8).
    let mut no_oota = if allow_indep_lb {
        build_armv8_ppo(events, po)
    } else {
        po.clone()
    };
    no_oota.union_with(rf);
    if !no_oota.is_acyclic() {
        return Err(if allow_indep_lb {
            "ARMv8 ppo U rf cycle (dependency/OOTA)"
        } else {
            "RC11 po U rf cycle (no-OOTA)"
        });
    }

    // 2. Release sequences (C++20 / RC11): w0 itself plus contiguous RMW chains in rf.
    let mut rs_heads: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, ev) in events.iter().enumerate() {
        if ev.kind != EventKind::InitWrite && !ev.is_plain && ev.kind.is_write() && ev.order.is_release() {
            rs_heads[i].push(i);
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for (i, ev) in events.iter().enumerate() {
            if !ev.kind.is_rmw() || ev.is_plain {
                continue;
            }
            if let Some(src) = ev.rf_from {
                let to_add: Vec<usize> = rs_heads[src]
                    .iter()
                    .copied()
                    .filter(|h| !rs_heads[i].contains(h))
                    .collect();
                if !to_add.is_empty() {
                    rs_heads[i].extend(to_add);
                    changed = true;
                }
            }
        }
    }

    // 3. Synchronizes-with (`sw`), including Release/Acquire fences.
    let mut f_rel_before: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut f_acq_after: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..n {
        if events[i].kind == EventKind::Fence && events[i].order.is_release() {
            for j in 0..n {
                if po.get(i, j) && events[i].tid == events[j].tid {
                    f_rel_before[j].push(i);
                }
            }
        }
        if events[i].kind == EventKind::Fence && events[i].order.is_acquire() {
            for j in 0..n {
                if po.get(j, i) && events[j].tid == events[i].tid {
                    f_acq_after[j].push(i);
                }
            }
        }
    }

    let mut sw = Relation::new(n);
    for (r, rev) in events.iter().enumerate() {
        if !rev.kind.is_read() || rev.is_plain {
            continue;
        }
        let Some(w) = rev.rf_from else {
            continue;
        };
        if events[w].kind == EventKind::InitWrite || events[w].is_plain {
            continue;
        }
        let r_acq = rev.order.is_acquire();
        // Direct release-head -> acquire/fence sync.
        for &w0 in &rs_heads[w] {
            if r_acq {
                sw.set(w0, r);
            }
            for &fa in &f_acq_after[r] {
                sw.set(w0, fa);
            }
        }
        // Release fence before `w` (or before any RMW in the release sequence leading to `w`).
        let mut chain_writes = vec![w];
        let mut cur = w;
        while events[cur].kind.is_rmw() && !events[cur].is_plain {
            if let Some(prev) = events[cur].rf_from {
                if events[prev].kind != EventKind::InitWrite && !events[prev].is_plain {
                    chain_writes.push(prev);
                    cur = prev;
                    continue;
                }
            }
            break;
        }
        for cw in chain_writes {
            if !events[cw].kind.is_write() || events[cw].is_plain {
                continue;
            }
            for &frel in &f_rel_before[cw] {
                if r_acq {
                    sw.set(frel, r);
                }
                for &fa in &f_acq_after[r] {
                    sw.set(frel, fa);
                }
            }
        }
    }

    // 4. Happens-before (`hb = (po ∪ sw)+`) must be irreflexive.
    let mut hb = po.clone();
    hb.union_with(&sw);
    hb.close_transitive();
    if !hb.is_irreflexive() {
        return Err("happens-before cycle");
    }

    // 5. Coherence (`eco = (rf ∪ co ∪ fr)+`, `(hb ; eco)` irreflexive).
    let mut eco = rf.clone();
    eco.union_with(co);
    eco.union_with(fr);
    eco.close_transitive();
    if !eco.is_irreflexive() {
        return Err("eco cycle");
    }
    for i in 0..n {
        for j in 0..n {
            if hb.get(i, j) && eco.get(j, i) {
                return Err("RC11 coherence violation (hb; eco)");
            }
        }
    }

    // 6. Repaired C11 `psc` acyclicity (Lahav et al., PLDI 2017).
    let is_sc: Vec<bool> = events
        .iter()
        .map(|e| e.kind != EventKind::InitWrite && !e.is_plain && e.order.is_seq_cst())
        .collect();
    let is_f_sc: Vec<bool> = events
        .iter()
        .map(|e| e.kind == EventKind::Fence && e.order.is_seq_cst())
        .collect();

    let mut po_neq = Relation::new(n);
    for i in 0..n {
        if events[i].loc.is_none() || events[i].tid == INIT_TID {
            continue;
        }
        for j in 0..n {
            if po.get(i, j) && events[j].loc.is_some() && events[i].loc != events[j].loc {
                po_neq.set(i, j);
            }
        }
    }

    let mut scb = po.clone();
    scb.union_with(co);
    scb.union_with(fr);
    for i in 0..n {
        for j in 0..n {
            if events[i].loc.is_some() && events[i].loc == events[j].loc && hb.get(i, j) {
                scb.set(i, j);
            }
        }
    }
    for a in 0..n {
        for x in 0..n {
            if !po_neq.get(a, x) {
                continue;
            }
            for y in 0..n {
                if !hb.get(x, y) {
                    continue;
                }
                for b in 0..n {
                    if po_neq.get(y, b) {
                        scb.set(a, b);
                    }
                }
            }
        }
    }

    let mut psc = Relation::new(n);
    // psc_base = ([SC] ∪ [F_sc]; hb?) ; scb ; ([SC] ∪ hb?; [F_sc])
    let mut left_sc: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut right_sc: Vec<Vec<usize>> = vec![Vec::new(); n];
    for x in 0..n {
        if is_sc[x] {
            left_sc[x].push(x);
            right_sc[x].push(x);
        }
        for (f, &f_sc) in is_f_sc.iter().enumerate() {
            if f_sc && hb.get(f, x) {
                left_sc[x].push(f);
            }
            if f_sc && hb.get(x, f) {
                right_sc[x].push(f);
            }
        }
    }
    for (x, lefts) in left_sc.iter().enumerate() {
        if lefts.is_empty() {
            continue;
        }
        for (y, rights) in right_sc.iter().enumerate() {
            if !scb.get(x, y) || rights.is_empty() {
                continue;
            }
            for &l in lefts {
                for &r in rights {
                    psc.set(l, r);
                }
            }
        }
    }
    // psc_f = [F_sc] ; (hb ∪ hb; eco; hb) ; [F_sc]
    for (f1, &f1_sc) in is_f_sc.iter().enumerate() {
        if !f1_sc {
            continue;
        }
        for (f2, &f2_sc) in is_f_sc.iter().enumerate() {
            if !f2_sc {
                continue;
            }
            if hb.get(f1, f2) {
                psc.set(f1, f2);
                continue;
            }
            'search: for x in 0..n {
                if !hb.get(f1, x) {
                    continue;
                }
                for y in 0..n {
                    if eco.get(x, y) && hb.get(y, f2) {
                        psc.set(f1, f2);
                        break 'search;
                    }
                }
            }
        }
    }
    if !psc.is_acyclic() {
        return Err("RC11 psc cycle");
    }

    Ok(GraphVerdict { hb })
}

fn build_armv8_ppo(events: &[Event], po: &Relation) -> Relation {
    let n = events.len();
    let mut ppo = Relation::new(n);
    for (j, b) in events.iter().enumerate() {
        // Explicit data and control dependencies order writes (prevents thin-air values).
        if b.kind.is_write() {
            for &src in &b.data_deps {
                ppo.set(src, j);
            }
            for &src in &b.ctrl_deps {
                ppo.set(src, j);
            }
        }
        for (i, a) in events.iter().enumerate() {
            if !po.get(i, j) {
                continue;
            }
            if a.kind == EventKind::InitWrite {
                ppo.set(i, j);
                continue;
            }
            // Same-location W->W, R->W, W->R remain ordered locally.
            if a.loc.is_some() && a.loc == b.loc && (a.kind.is_write() || b.kind.is_write()) {
                ppo.set(i, j);
                continue;
            }
            // Acquire read orders po-later ops; Release write orders po-prior ops.
            if a.kind.is_read() && !a.is_plain && a.order.is_acquire() {
                ppo.set(i, j);
                continue;
            }
            if b.kind.is_write() && !b.is_plain && b.order.is_release() {
                ppo.set(i, j);
                continue;
            }
            // Intervening fences.
            for (k, mid) in events.iter().enumerate() {
                if mid.kind != EventKind::Fence || !po.get(i, k) || !po.get(k, j) {
                    continue;
                }
                match mid.order {
                    MemoryOrder::AcqRel | MemoryOrder::SeqCst => {
                        ppo.set(i, j);
                        break;
                    }
                    MemoryOrder::Acquire if a.kind.is_read() => {
                        ppo.set(i, j);
                        break;
                    }
                    MemoryOrder::Release if b.kind.is_write() => {
                        ppo.set(i, j);
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    ppo
}

/// Returns the first conflicting pair `(a, b, loc)` with at least one plain access
/// and at least one write that is unordered by `hb`.
pub(crate) fn find_data_race(events: &[Event], hb: &Relation) -> Option<(usize, usize, LocId)> {
    for i in 0..events.len() {
        let a = &events[i];
        if a.kind == EventKind::InitWrite {
            continue;
        }
        let Some(loc) = a.loc else {
            continue;
        };
        for (j, b) in events.iter().enumerate().skip(i + 1) {
            if b.kind == EventKind::InitWrite || b.loc != Some(loc) || b.tid == a.tid {
                continue;
            }
            if !(a.kind.is_write() || b.kind.is_write()) {
                continue;
            }
            if !(a.is_plain || b.is_plain) {
                continue;
            }
            if !hb.get(i, j) && !hb.get(j, i) {
                return Some((i, j, loc));
            }
        }
    }
    None
}
