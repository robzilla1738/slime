//! A generic Copy bound must preserve the original after local binding.
#[path = "support/t11_t12_parity.rs"]
#[allow(dead_code)]
mod support;

const SOURCE: &str = r#"
trait Weight { fn value(self) -> u32 }
impl Weight for u32 { fn value(self) -> u32 { self } }
fn twice<T: Copy + Shareable + Weight>(take x: T) -> u32 {
    let other: T = x
    let a = other.value()
    x.value() + a
}
pub fn run() -> i32 { twice(6u32).to_i32() }
"#;

#[test]
fn copy_bound_survives_binding() {
    support::run_4_backends_i32("generic_copy_local", SOURCE, &[("run", 12)], false);
}
