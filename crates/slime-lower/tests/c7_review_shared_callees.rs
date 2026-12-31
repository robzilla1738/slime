//! Repeated lowering and specialization must not modify a shared callee.
use slime_lower::{compile_source, lower_to_mir_with_sharing, verify_mir, BuildProfile};
use slime_vm::{Value, Vm};
use std::fmt::Write;

#[test]
fn distinct_trait_calls_and_repeated_large_callees_survive_relowering() {
    let mut source = String::from("fn accumulate(x: i32) -> i32 {\nlet mut n = x\n");
    for i in 1..=96 {
        writeln!(source, "n += {i}").expect("write statement");
    }
    source.push_str(
        r#"
    n
}
trait Read {
    fn make(x: i32) -> Self
    fn score(self) -> i32
}
struct A { v: i32 }
struct B { v: i32 }
impl Read for A {
    fn make(x: i32) -> Self { A { v: x + 2 } }
    fn score(self) -> i32 { accumulate(self.v) }
}
impl Read for B {
    fn make(x: i32) -> Self { B { v: x * 3 } }
    fn score(self) -> i32 { accumulate(self.v) + 10 }
}
fn score_pair<T: Read>(x: i32) -> i32 {
    let a = T.make(x)
    let b = T.make(x + 1)
    a.score() + b.score()
}
pub fn repeated(x: i32) -> i32 {
    score_pair.<A>(x) + score_pair.<B>(x) + score_pair.<A>(x + 3) + accumulate(x)
}
"#,
    );
    let (hir, check) = compile_source(&source).expect("check");
    for share in [true, false, true] {
        let (mut mir, _, _) =
            lower_to_mir_with_sharing("repeated", &hir, &check, BuildProfile::Dev, share)
                .expect("lower");
        verify_mir(&mut mir).expect("verify");
        assert_eq!(
            mir.functions
                .iter()
                .filter(|f| f.name == "accumulate")
                .count(),
            1
        );
        assert_eq!(
            mir.functions
                .iter()
                .filter(|f| f.name.starts_with("__score_pair_mono_"))
                .count(),
            2
        );
        let mut vm = Vm::new(&mir);
        for x in [3, -7, 0, 99] {
            // Seven applications of accumulate. The three pairs contribute
            // (2x+5), (6x+23), (2x+11) and the last direct call contributes x.
            let expected = 7 * (96 * 97 / 2) + 11 * x + 39;
            assert_eq!(
                vm.call_by_name("repeated", vec![Value::I32(x)]),
                Ok(Value::I32(expected))
            );
        }
    }
}
