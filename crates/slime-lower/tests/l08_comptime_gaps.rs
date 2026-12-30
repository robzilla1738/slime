//! Failing-first baseline proof of L08 gaps on `origin/v0.1.0/integration` (`24f28042`),
//! paired with passing controls for existing `comptime for` reflection.

use slime_check::{check_module_for_target, PointerWidth};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_lower::{lower_to_mir_with_profile, BuildProfile};
use slime_syntax::parse;
use slime_vm::{Value, Vm};

fn compile_ok(src: &str, width: PointerWidth) -> Result<slime_mir::Module, Vec<String>> {
    let parsed = parse(FileId(0), src);
    if parsed.diagnostics.has_errors() {
        return Err(parsed
            .diagnostics
            .as_slice()
            .iter()
            .map(|d| format!("{}: {}", d.code.as_ref().map(|c| c.as_str()).unwrap_or("?"), d.message))
            .collect());
    }
    let hir = lower_module(ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return Err(hir
            .diagnostics
            .as_slice()
            .iter()
            .map(|d| format!("{}: {}", d.code.as_ref().map(|c| c.as_str()).unwrap_or("?"), d.message))
            .collect());
    }
    let check = check_module_for_target(&hir, width);
    if check.diagnostics.has_errors() {
        return Err(check
            .diagnostics
            .as_slice()
            .iter()
            .map(|d| format!("{}: {}", d.code.as_ref().map(|c| c.as_str()).unwrap_or("?"), d.message))
            .collect());
    }
    lower_to_mir_with_profile("l08_gap", &hir, &check, BuildProfile::Dev).map_err(|ds| {
        ds.into_iter()
            .map(|d| format!("{}: {}", d.code.as_ref().map(|c| c.as_str()).unwrap_or("?"), d.message))
            .collect()
    })
}

#[test]
fn control_existing_comptime_for_reflection_passes() {
    let src = r#"
@copy
struct Pair { a: i32, b: f32 }
pub fn main() -> i32 {
    let mut sum = 0i32
    comptime for f in Pair.fields {
        sum += f.index.to_i32() + f.name.len().to_i32()
    }
    sum
}
"#;
    let mir = compile_ok(src, PointerWidth::W64).expect("control must compile");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::I32(3));
}

#[test]
fn gap_comptime_block_eval_not_supported_yet() {
    let src = r#"
fn square(x: i32) -> i32 { x * x }
pub fn main() -> i32 {
    comptime { square(7i32) }
}
"#;
    let mir = compile_ok(src, PointerWidth::W64).expect("comptime block should compile and evaluate");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::I32(49));
}

#[test]
fn gap_layout_reflection_properties_missing() {
    let src = r#"
@copy
struct GpuVert { pos: vec3, id: u32 }
pub fn main() -> u64 {
    let mut acc = 0u64
    comptime for f in GpuVert.fields {
        acc += f.offset.to_u64() + f.size.to_u64() + f.align.to_u64()
        acc += f.gpu_offset.to_u64() + f.gpu_size.to_u64() + f.gpu_align.to_u64()
    }
    acc
}
"#;
    let mir = compile_ok(src, PointerWidth::W64).expect("layout reflection properties should compile");
    let mut vm = Vm::new(&mir);
    let Value::U64(v) = vm.call_by_name("main", vec![]).expect("vm") else { panic!("expected u64") };
    assert!(v > 0);
}

#[test]
fn gap_comptime_if_index_and_variant_attrs_missing() {
    let src = r#"
enum Msg {
    @copy
    Ping,
    Pong(i32),
}
pub fn main() -> i32 {
    let mut acc = 0i32
    comptime for v in Msg.variants {
        if v.index == 0u32 && v.has_attr("copy") {
            acc += 10i32
        }
    }
    acc
}
"#;
    let mir = compile_ok(src, PointerWidth::W64).expect("variant index comparison and attrs should work");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::I32(10));
}

#[test]
fn gap_derive_fn_not_supported_yet() {
    let src = r#"
derive fn my_tag(info: TypeInfo) -> Items {
    let mut out = items_new()
    let n = info.fields.len()
    out.items.push(item_const("{info.name}_FIELD_COUNT", true, "usize", "{n}usize", ""))
    out
}

@derive(my_tag)
struct Rec { a: i32, b: i32 }

pub fn main() -> usize { Rec_FIELD_COUNT }
"#;
    let (hir, check) = slime_lower::compile_source_for_target_with_edition(
        src,
        PointerWidth::W64,
        slime_syntax::Edition::V05,
    )
    .expect("derive fn should parse and expand");
    let mir = lower_to_mir_with_profile("l08_gap", &hir, &check, BuildProfile::Dev)
        .expect("lower expanded derive fn");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::U64(2));
}
