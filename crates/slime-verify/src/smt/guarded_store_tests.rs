use super::*;
use crate::{lower_source, ContractOverride, LoopSpec};

#[test]
fn conditional_store_carries_later_indices_to_each_common_base_only() {
    let terms = [
        "(= t (store xs i x))",
        "(= f (store xs j y))",
        "(= updated (store (ite c t f) k z))",
        "(= other (store (ite c t ys) p x))",
    ]
    .map(str::to_owned);
    let goal = parse_sexps("(= (select updated last) (select other unrelated))")
        .pop()
        .expect("selections");
    let (aliases, indices) = collect_array_index_terms(&terms, &goal, &[]);
    assert_eq!(aliases.get("updated").map(String::as_str), Some("xs"));
    assert!(!aliases.contains_key("other"));
    assert!(indices["xs"].iter().any(|idx| idx == "last"));
    assert!(!indices["xs"].iter().any(|idx| idx == "unrelated"));
}

#[test]
fn both_writes_and_the_later_loop_remain_in_each_guarded_proof() {
    let mut spec = ContractOverride::default();
    spec.loops.insert(
        0,
        LoopSpec {
            invariants: vec!["n <= 1u32".into()],
            decreases: Some("n".into()),
        },
    );
    let z3 = resolve_z3_bin(None).expect("Z3 required");
    for bits in [PointerBits::W32, PointerBits::W64] {
        for (yes, no, valid) in [(9, 7, true), (8, 7, false), (9, 8, false)] {
            let src = format!(
                "fn example(mut xs: [u32], first: bool, again: bool) -> u32
                requires xs.len() == 1usize
                ensures |out| (first && out == 9u32) || (!first && out == 7u32)
            {{
                if first {{ xs[0usize] = {yes}u32 }} else {{ xs[0usize] = {no}u32 }}
                if again {{
                    let mut n = 1u32
                    while n > 0u32 {{ n -= 1u32 }}
                    let _ = n
                }}
                xs[0usize]
            }}"
            );
            let p = lower_source(&src, "example", bits, Some(&spec)).expect("lower");
            for take_loop in [false, true] {
                let mut enc = Encoder::new_split(&p, vec![take_loop]);
                let q = enc.encode_function(&p.target).expect("encode");
                assert_eq!(enc.first_unsplit_branch, None);
                assert_eq!(enc.branch_idx, 1);
                let script = q.render_check(&q.vcs, false, true);
                assert!(script.contains("(ite "));
                let result = run_z3_raw(&z3, &script, 2000);
                assert!(matches!(
                    (valid, result),
                    (true, Z3RawStatus::Unsat) | (false, Z3RawStatus::Sat)
                ));
            }
        }
    }
}
