// Matched Rust comparator for bench/l03/compiler_ir.slime (zero unsafe).
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct Inst {
    op: i32,
    a: i32,
    b: i32,
    val: i32,
    _live: bool,
}

#[derive(Clone, Copy)]
struct Block {
    _first_inst: usize,
    _inst_count: usize,
    succ0: i32,
    succ1: i32,
    reachable: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FoldKey {
    op: i32,
    a: i32,
    b: i32,
}

fn main() {
    let nblocks = 4096usize;
    let mut blocks = Vec::with_capacity(nblocks);
    let mut insts = Vec::with_capacity(nblocks * 4);
    for bi in 0..nblocks {
        let first = insts.len();
        insts.push(Inst { op: 0, a: 0, b: 0, val: (bi % 17) as i32, _live: true });
        insts.push(Inst { op: 0, a: 0, b: 0, val: (bi % 11) as i32, _live: true });
        insts.push(Inst { op: 1, a: first as i32, b: (first + 1) as i32, val: 0, _live: true });
        insts.push(Inst { op: 2, a: (first + 2) as i32, b: (first + 1) as i32, val: 0, _live: true });
        let s0 = if bi * 2 + 1 < nblocks { (bi * 2 + 1) as i32 } else { -1 };
        let s1 = if bi * 2 + 2 < nblocks { (bi * 2 + 2) as i32 } else { -1 };
        blocks.push(Block { _first_inst: first, _inst_count: 4, succ0: s0, succ1: s1, reachable: false });
    }
    let mut stack = Vec::with_capacity(nblocks);
    stack.push(0usize);
    let mut reached = 0usize;
    while let Some(b) = stack.pop() {
        if blocks[b].reachable {
            continue;
        }
        blocks[b].reachable = true;
        reached += 1;
        if blocks[b].succ0 >= 0 { stack.push(blocks[b].succ0 as usize); }
        if blocks[b].succ1 >= 0 { stack.push(blocks[b].succ1 as usize); }
    }
    let mut gvn: HashMap<FoldKey, i32> = HashMap::with_capacity(2048);
    let mut folded_sum: i64 = 0;
    for _ in 0..10 {
        for ii in 0..insts.len() {
            let op = insts[ii].op;
            if op == 1 || op == 2 {
                let va = insts[insts[ii].a as usize].val;
                let vb = insts[insts[ii].b as usize].val;
                let key = FoldKey { op, a: va, b: vb };
                let res = *gvn.entry(key).or_insert_with(|| if op == 1 { va + vb } else { va * vb });
                insts[ii].val = res;
                folded_sum += res as i64;
            }
        }
    }
    println!("{reached}");
    println!("{folded_sum}");
}
