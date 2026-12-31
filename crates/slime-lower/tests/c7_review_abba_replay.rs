//! Exercise an AB-BA cycle through Slime source, including schedule replay.
use slime_lower::{compile_source_with_edition, lower_to_mir, verify_mir};
use slime_mir::TrapCode;
use slime_syntax::Edition;
use slime_vm::{TaskSchedule, Vm, VmError};

#[test]
fn rendezvous_deadlock_replays_both_waits_in_either_spawn_order() {
    let sender = r#"
        spawn {
            let _ = a.with(|mut x| {
                match gate.send_wait(1u64, inf) {
                    SendWaitResult.Ok => (),
                    _ => { assert false },
                }
                b.with(|mut y| y.to_i64())
            })
        }"#;
    let receiver = r#"
        spawn {
            let _ = b.with(|mut y| {
                match gate.recv_wait(inf) {
                    RecvWaitResult.Item(_) => (),
                    _ => { assert false },
                }
                a.with(|mut x| x.to_i64())
            })
        }"#;
    for (first, second) in [(sender, receiver), (receiver, sender)] {
        let source = format!(
            r#"
pub fn run() -> i32 {{
    let a: Lock<u64> = Lock.new(0u64)
    let b: Lock<u64> = Lock.new(0u64)
    let gate: Chan<u64> = Chan.rendezvous()
    let inf = 18446744073709551615u64
    tasks {{ {first} {second} }}
    0
}}"#
        );
        let (hir, checked) = compile_source_with_edition(&source, Edition::V05).expect("check");
        let mut module = lower_to_mir("abba", &hir, &checked).expect("lower");
        verify_mir(&mut module).expect("verify");
        for seed in 0..256 {
            let mut schedule = TaskSchedule::seeded(seed);
            let result = Vm::new(&module).call_scheduled("run", vec![], &mut schedule);
            let Err(VmError::Trap {
                code: TrapCode::Panic,
                message,
                ..
            }) = &result
            else {
                panic!("seed {seed}: {result:?}");
            };
            assert!(message.contains("deadlock"), "{message}");
            for lock in [1, 2] {
                assert!(
                    message.contains(&format!("waiting on lock({lock})")),
                    "seed {seed}: {message}"
                );
            }
            let mut replay = TaskSchedule::from_history(schedule.history().to_vec());
            assert_eq!(
                result,
                Vm::new(&module).call_scheduled("run", vec![], &mut replay),
                "seed {seed}"
            );
        }
    }
}
