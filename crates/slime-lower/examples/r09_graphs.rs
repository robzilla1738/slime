//! Run the dependency classes produced by evidence/orders/R09/graphs.py.
//! Compile each graph size once and supply every dependency mask at runtime.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_lower::{compile_source_with_edition, lower_to_mir, verify_mir};
use slime_mir::TrapCode;
use slime_syntax::Edition;
use slime_vm::Value;
use std::{fs, path::PathBuf};

fn main() {
    let dir = PathBuf::from(std::env::args_os().nth(1).expect("graph directory"));
    let mut checked = 0;
    for n in 1..=6 {
        let text =
            fs::read_to_string(dir.join(format!("graph{n}.slime"))).expect("read generated graph");
        let (hir, analysis) = compile_source_with_edition(&text, Edition::V05).expect("type check");
        let mut module = lower_to_mir("graphs", &hir, &analysis).expect("lower");
        verify_mir(&mut module).expect("verify");
        let mut jit = LiveSession::new(module, JitOptions::default()).expect("JIT");
        let cases =
            fs::read_to_string(dir.join(format!("cases{n}.txt"))).expect("read graph classes");
        for line in cases.lines() {
            let mut fields = line
                .split_whitespace()
                .map(|v| v.parse::<u64>().expect("unsigned graph field"));
            let slots = fields.next().expect("live bound");
            let mask = fields.next().expect("dependency matrix");
            let completes = fields.next().expect("expected outcome") != 0;
            let answer = jit.call_by_name("graph", vec![Value::U64(slots), Value::U64(mask)]);
            if completes {
                assert_eq!(
                    answer.unwrap_or_else(|e| panic!("n={n} {line}: {e:?}")),
                    Value::U64((1 << n) - 1)
                );
            } else {
                assert!(
                    matches!(
                        answer,
                        Err(CraneliftError::Trap {
                            code: TrapCode::Panic,
                            ..
                        })
                    ),
                    "n={n} {line}: {answer:?}"
                );
                let detail = &jit.last_trap().expect("deadlock details").detail;
                assert!(
                    detail.contains("task #") && detail.contains("recv_wait"),
                    "n={n} {line}: {detail}"
                );
            }
            checked += 1;
            if checked % 500 == 0 {
                println!("checked {checked}, n={n} {line}");
            }
        }
        println!("passed through n={n}, {checked} representatives");
    }
}
