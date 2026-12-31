//! SysV AMD64 must never split a C slice between the final argument register
//! and the stack. Exercise declarations, aliased symbols, and Slime callers.
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel};
use slime_lower::compile_to_mir;
use slime_mir::verify_all;

const SRC: &str = r#"
@copy
struct Page { first:u64, second:u64, third:u64, mask:u64 }
pub fn select(a:[u64], b:[u64], c:[u64], mask:u64, mut out:[u64]) -> Page {
    out[0usize] = c[0usize] + mask
    Page { first:a[0usize], second:b[0usize], third:c[0usize], mask:mask }
}
pub fn relay(a:[u64], b:[u64], c:[u64], mask:u64, mut out:[u64]) -> Page {
    select(a,b,c,mask,mut out)
}
pub fn sum(scale:f64, a:[u64], b:[u64], c:[u64], tail:u64) -> u64 {
    a[0usize]+b[0usize]+c[0usize]+tail
}
"#;

#[test]
fn sysv_keeps_slice_descriptors_whole() {
    let mut module = compile_to_mir("slice_abi", SRC).expect("lower");
    verify_all(&mut module).expect("verify");
    let opts = CodegenOptions {
        native_triple: if cfg!(target_os = "macos") {
            "x86_64-apple-darwin"
        } else {
            "x86_64-pc-linux-gnu"
        }
        .into(),
        export_aliases: vec![
            ("relay".into(), "project".into()),
            ("sum".into(), "sum".into()),
        ],
        ..Default::default()
    };
    let ir = emit_module(&module, &opts).expect("emit").llvm_ir;
    for name in ["select", "relay", "project"] {
        let signature = ir
            .lines()
            .find(|l| l.starts_with("define ") && l.contains(&format!("@{name}(")))
            .expect("signature");
        assert_eq!(
            signature.matches("byval(%slime.Slice)").count(),
            2,
            "{signature}"
        );
    }
    let sum = ir
        .lines()
        .find(|l| l.starts_with("define ") && l.contains("@sum("))
        .expect("sum");
    assert!(!sum.contains("byval"), "{sum}");
    if cfg!(all(target_arch = "x86_64", not(target_os = "windows"))) {
        let driver = r#"
            #include <stdint.h>
            #include <stddef.h>
            typedef struct {uint64_t *data; size_t len;} Slice;
            typedef struct {uint64_t first,second,third,mask;} Page;
            extern Page project(Slice,Slice,Slice,uint64_t,Slice);
            extern uint64_t sum(double,Slice,Slice,Slice,uint64_t);
            int main(void) {
                uint64_t x = 11, y = 17, z = 31, result = 0;
                Slice a = {&x,1}, b = {&y,1}, c = {&z,1}, d = {&result,1};
                Page p = project(a,b,c,5,d);
                return p.first!=11 || p.second!=17 || p.third!=31 || p.mask!=5 ||
                    result!=36 || sum(0.5,a,b,c,5)!=64;
            }
        "#;
        for opt_level in [OptLevel::O0, OptLevel::O3] {
            let opts = CodegenOptions {
                opt_level,
                ..opts.clone()
            };
            let out = std::env::temp_dir()
                .join(format!("slime-sysv-{}-{opt_level:?}", std::process::id()));
            let bin = compile_native(&ir, &out, &opts, Some(driver)).expect("native");
            let status = std::process::Command::new(bin.path).status().expect("run");
            assert!(status.success(), "{opt_level:?} {status}");
        }
    }
}
