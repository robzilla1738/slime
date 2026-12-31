use super::*;

fn brute_force_closure(
    direct: &[DirectSummary],
    callee_lists: &[Vec<FuncId>],
) -> (Vec<bool>, Vec<DirectSummary>) {
    let n = direct.len();
    let mut reaches: Vec<HashSet<usize>> = (0..n)
        .map(|i| callee_lists[i].iter().map(|c| c.index()).filter(|&ci| ci < n).collect())
        .collect();
    let mut r_changed = true;
    while r_changed {
        r_changed = false;
        let snap = reaches.clone();
        for i in 0..n {
            for &j in &snap[i] {
                for &k in &snap[j] {
                    if reaches[i].insert(k) {
                        r_changed = true;
                    }
                }
            }
        }
    }
    let recursive: Vec<bool> = (0..n)
        .map(|i| reaches[i].contains(&i) || reaches[i].iter().any(|&j| reaches[j].contains(&j)))
        .collect();
    let mut closure = direct.to_vec();
    let mut changed = true;
    let mut iters = 0usize;
    while changed && iters <= n + 1 {
        changed = false;
        iters += 1;
        let snap = closure.clone();
        for i in 0..n {
            for &cid in &callee_lists[i] {
                let ci = cid.index();
                if ci == i {
                    continue;
                }
                let before = summary_tuple(&closure[i]);
                let Some(cs) = snap.get(ci) else {
                    closure[i].has_extern_or_indirect = true;
                    closure[i].has_opaque_effect = true;
                    closure[i].has_trap = true;
                    if before != summary_tuple(&closure[i]) {
                        changed = true;
                    }
                    continue;
                };
                merge_summary(&mut closure[i], cs);
                if before != summary_tuple(&closure[i]) {
                    changed = true;
                }
            }
        }
    }
    (recursive, closure)
}

fn summary_tuple(s: &DirectSummary) -> (bool, bool, bool, bool, bool, bool, bool, bool, bool, usize) {
    (
        s.acyclic,
        s.has_trap,
        s.has_global_read,
        s.has_global_write,
        s.has_arg_read,
        s.has_arg_write,
        s.has_opaque_effect,
        s.has_sync,
        s.has_extern_or_indirect,
        s.direct_callees,
    )
}

fn next_rand(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

#[test]
fn tarjan_scc_closure_matches_bruteforce_oracle() {
    let (r0, c0) = compute_call_closure(&[], &[]);
    assert!(r0.is_empty() && c0.is_empty());

    let mut seed = 0x51a7_e018_beef_cafe_u64;
    for case in 0..500usize {
        let n = if case < 4 { case + 1 } else { (next_rand(&mut seed) as usize % 18) + 1 };
        let mut direct = Vec::with_capacity(n);
        let mut callee_lists = Vec::with_capacity(n);
        for i in 0..n {
            let mut edges = Vec::new();
            let edge_count = next_rand(&mut seed) as usize % 4;
            for _ in 0..edge_count {
                // Occasionally emit an out-of-bounds FuncId to test unknown callees.
                let target = if next_rand(&mut seed).is_multiple_of(19) {
                    n + (next_rand(&mut seed) as usize % 3)
                } else {
                    next_rand(&mut seed) as usize % n
                };
                edges.push(FuncId(target as u32));
            }
            let bits = next_rand(&mut seed);
            direct.push(DirectSummary {
                acyclic: bits & 1 != 0,
                has_trap: bits & 2 != 0,
                has_global_read: bits & 4 != 0,
                has_global_write: bits & 8 != 0,
                has_arg_read: bits & 16 != 0,
                has_arg_write: bits & 32 != 0,
                has_opaque_effect: bits & 64 != 0,
                has_sync: bits & 128 != 0,
                has_extern_or_indirect: bits & 256 != 0,
                direct_callees: i + edges.len(),
            });
            callee_lists.push(edges);
        }
        let (exp_rec, exp_cl) = brute_force_closure(&direct, &callee_lists);
        let (got_rec, got_cl) = compute_call_closure(&direct, &callee_lists);
        assert_eq!(got_rec, exp_rec, "case {case} recursive mismatch");
        let exp_t: Vec<_> = exp_cl.iter().map(summary_tuple).collect();
        let got_t: Vec<_> = got_cl.iter().map(summary_tuple).collect();
        assert_eq!(got_t, exp_t, "case {case} closure mismatch");
    }
}

#[test]
fn call_dst_effects_and_clean_group_zero() {
    let sp = slime_mir::Span::synthetic();
    let mut m = Module::new("proved_call_dst");

    let mut id_fn = Function::new("id_i32", Type::I32, sp);
    let id_x = id_fn.add_param("x", Type::I32, false, sp);
    let ib = id_fn.add_block();
    id_fn.entry_block = ib;
    id_fn.block_mut(ib).set_term(Terminator::Return {
        value: Operand::copy_local(id_x),
        span: sp,
    });
    let id_fid = m.add_function(id_fn);

    // *out = id_i32(x) must be ArgMemReadWrite (not ArgMemRead).
    let mut out_fn = Function::new("write_out_via_call", Type::Unit, sp);
    out_fn.is_pub = true;
    let out_p = out_fn.add_param(
        "out",
        Type::Ref {
            inner: Box::new(Type::I32),
            mutable: true,
        },
        false,
        sp,
    );
    let out_x = out_fn.add_param("x", Type::I32, false, sp);
    let ob0 = out_fn.add_block();
    let ob1 = out_fn.add_block();
    out_fn.entry_block = ob0;
    out_fn.block_mut(ob0).set_term(Terminator::Call {
        callee: Operand::FuncRef(id_fid),
        args: vec![Operand::copy_local(out_x)],
        dst: Some(Place {
            local: out_p,
            projections: vec![Projection::Deref],
        }),
        next: ob1,
        span: sp,
    });
    out_fn.block_mut(ob1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    let out_fid = m.add_function(out_fn);

    // s[i] = id_i32(x) can trap on bounds check so memory effect must stay Unknown.
    let mut slice_fn = Function::new("write_slice_via_call", Type::Unit, sp);
    slice_fn.is_pub = true;
    let s_p = slice_fn.add_param(
        "s",
        Type::Slice {
            elem: Box::new(Type::I32),
            mutable: true,
        },
        false,
        sp,
    );
    let s_i = slice_fn.add_param("i", Type::U64, false, sp);
    let s_x = slice_fn.add_param("x", Type::I32, false, sp);
    let sb0 = slice_fn.add_block();
    let sb1 = slice_fn.add_block();
    slice_fn.entry_block = sb0;
    slice_fn.block_mut(sb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(id_fid),
        args: vec![Operand::copy_local(s_x)],
        dst: Some(Place {
            local: s_p,
            projections: vec![Projection::Index(s_i)],
        }),
        next: sb1,
        span: sp,
    });
    slice_fn.block_mut(sb1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    let slice_fid = m.add_function(slice_fn);

    let depth_plan = slime_mir::analyze_call_depth(&m, &[], slime_mir::DEFAULT_MAX_CALL_DEPTH);
    let facts = analyze_module(&m, Target::Native, &[], crate::emit::TrapMode::Unreachable, &depth_plan, &[]);
    assert_eq!(facts.fns[&out_fid].memory, MemoryEffect::ArgMemReadWrite);
    assert!(facts.fns[&out_fid].willreturn);
    assert_eq!(facts.fns[&slice_fid].memory, MemoryEffect::Unknown);
    assert!(!facts.fns[&slice_fid].willreturn);

    // Even when every MIR function is pure, attributes #0 must remain effect-free.
    let mut pure_mod = Module::new("pure_only");
    let mut pf = Function::new("pure_id", Type::I32, sp);
    let px = pf.add_param("x", Type::I32, false, sp);
    let pb = pf.add_block();
    pf.entry_block = pb;
    pf.block_mut(pb).set_term(Terminator::Return {
        value: Operand::copy_local(px),
        span: sp,
    });
    let pfid = pure_mod.add_function(pf);
    let pure_depth = slime_mir::analyze_call_depth(&pure_mod, &[], slime_mir::DEFAULT_MAX_CALL_DEPTH);
    let pure_facts = analyze_module(&pure_mod, Target::Native, &[], crate::emit::TrapMode::Unreachable, &pure_depth, &[]);
    let (groups, ir) = pure_facts.assign_attr_groups(&pure_mod, "\"target-cpu\"=\"x86-64\"");
    assert_eq!(ir.lines().next(), Some("attributes #0 = { \"target-cpu\"=\"x86-64\" }"));
    let gid = groups[&pfid];
    assert_ne!(gid, 0);
    assert!(ir.contains(&format!("attributes #{gid} = {{ \"target-cpu\"=\"x86-64\" memory(none)")));
}
