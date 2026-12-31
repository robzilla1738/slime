use super::Bridge;
use slime_mir::autodiff::cfg::{analyze_cfg, is_checkpointable_loop};
use slime_mir::{BlockId, ConstValue, Function, Module, Operand, Span, Terminator, Type};

fn ids<'a>(list: impl IntoIterator<Item = &'a BlockId>) -> Vec<u32> {
    list.into_iter().map(|id| id.0).collect()
}

fn input(f: &Function) -> String {
    let successors: Vec<_> = f
        .blocks
        .iter()
        .map(|b| ids(&b.terminator.successors()))
        .collect();
    format!("cfg\t{}\t{successors:?}", f.entry_block.0)
}

fn artifact(f: &Function) -> String {
    let cfg = analyze_cfg(f);
    let predecessors = cfg.preds.iter().map(ids).collect::<Vec<_>>();
    let doms = cfg.doms.iter().map(ids).collect::<Vec<_>>();
    let loops = cfg.loops.iter().map(|lp| format!(
        r#"{{"header":{},"depth":{},"latches":{:?},"body":{:?},"exits":{:?},"checkpointable":{}}}"#,
        lp.header.0, lp.depth, ids(&lp.latches), ids(&lp.body), ids(&lp.exits),
        is_checkpointable_loop(&cfg, lp)
    )).collect::<Vec<_>>().join(",");
    format!(
        r#"{{"predecessors":{predecessors:?},"reachable":{:?},"dominators":{doms:?},"loops":[{loops}]}}"#,cfg.reachable
    ).replace(' ', "")
}

// Repeat after an unrelated statement edit, change a successor, then
// restore the exact original shape. Recompute the Rust answer every time.
fn compare(bridge: &mut Bridge, f: &Function, prev: &mut String) {
    let query = input(f);
    let expected = if *prev == query { "hit" } else { "miss" };
    let reply = bridge.query(&query);
    assert_eq!(reply, format!("{expected} {}", artifact(f)), "{}", f.name);
    *prev = query;
}

fn generated(seed: &mut u32, n: u32) -> Function {
    let mut next = || {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *seed >> 8
    };
    let span = Span::synthetic();
    let mut f = Function::new("generated", Type::Unit, span);
    f.entry_block = BlockId(next() % n);
    for _ in 0..n {
        let id = f.add_block();
        let term = match next() % 6 {
            0 => Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span,
            },
            1 => Terminator::Goto(BlockId(next() % n)),
            2 => Terminator::SwitchInt {
                discr: Operand::Const(ConstValue::U32(1)),
                targets: (0..3).map(|v| (v, BlockId(next() % n))).collect(),
                otherwise: BlockId(next() % n),
                span,
            },
            _ => Terminator::Branch {
                cond: Operand::Const(ConstValue::Bool(true)),
                then_block: BlockId(next() % n),
                else_block: BlockId(next() % n),
                span,
            },
        };
        f.block_mut(id).set_term(term);
    }
    f
}

pub(super) fn exercise(bridge: &mut Bridge) {
    let mut prev = String::new();
    for update in [
        "i += 1i32",
        "i += 2i32",
        "if i == 1i32 { i += 2i32 } else { i += 1i32 }",
        "i += 1i32",
    ] {
        let code = format!(
            "pub fn run(n:i32)->i32 {{
            let mut i = 0i32
            let mut sum = 0i32
            while i < n {{
                let mut j = 0i32
                while j < i {{
                    sum += j
                    j += 1i32
                }}
                {update}
            }}
            sum
        }}"
        );
        let m = slime_lower::compile_to_mir("input", &code).expect("actual Slime lowering");
        let f = m.func_by_name("run").expect("compiled function");
        assert_eq!(analyze_cfg(f).loops.len(), 2);
        compare(bridge, f, &mut prev);
    }
    let mut seed = 0x510e527f;
    for i in 0..384 {
        let f = generated(&mut seed, 1 + i % 24);
        compare(bridge, &f, &mut prev);
        compare(bridge, &f, &mut prev);
    }
    for entry in [true, false] {
        let mut broken = generated(&mut seed, 4);
        if entry {
            broken.entry_block = BlockId(4);
        } else {
            broken
                .block_mut(BlockId(0))
                .set_term(Terminator::Goto(BlockId(4)));
        }
        let reply = bridge.query(&input(&broken));
        let mut m = Module::new("invalid");
        m.add_function(broken);
        let diagnostics = slime_mir::verify_module(&m).expect_err("invalid CFG");
        assert!(diagnostics.iter().any(|d| d.code == "E_BAD_CFG"));
        assert_eq!(
            reply,
            if entry {
                "!E_BAD_CFG invalid entry"
            } else {
                "!E_BAD_CFG invalid successor"
            }
        );
    }
    eprintln!("P10 graph parity: 384 generated graphs twice, four nested-loop revisions, two E_BAD_CFG controls");
}
