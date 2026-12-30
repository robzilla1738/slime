//! Differential parity tests for mixed-field structs stored in fixed-size arrays `[S; N]`
//! across VM, Cranelift JIT, LLVM native (`-O0` and `-O3`), and freestanding Wasm32.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_cranelift::{JitOptions, LiveSession};
use slime_hir::PointerWidth;
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_mir::Module;
use slime_vm::{Value, Vm};

const SRC: &str = r#"
@copy struct JpegComp {
    id: u8,
    h_samp: u8,
    v_samp: u8,
    tq: u8,
    td: u8,
    ta: u8,
    dc_pred: i32,
}

@copy struct PadU8I64 {
    a: u8,
    b: i64,
    c: u8,
}

@copy struct PadU16I32 {
    a: u16,
    b: i32,
    c: u8,
    d: u16,
}

@copy struct MixedFloatBool {
    a: u8,
    b: f64,
    c: bool,
    d: u16,
    e: i64,
}

@copy struct SignedNarrow {
    a: i8,
    b: i16,
    c: u8,
    d: u64,
}

@copy struct Odd3 {
    a: u8,
    b: u8,
    c: u8,
}

@copy struct TrailPad {
    a: i32,
    b: u8,
}

@copy struct Outer {
    tag: u8,
    inner: JpegComp,
    bytes: [u8; 4],
    tail: i64,
}

struct NonCopyMixed {
    tag: u8,
    val: i64,
    flag: u16,
}

type Byte4 = [u8; 4]

@copy struct AliasedNested {
    tag: u8,
    grid: [Byte4; 2],
    sum: i64,
}

fn mix(h: u64, v: u64) -> u64 {
    (h ^ v).wrapping_mul(1099511628211u64)
}

fn mix_i64(h: u64, v: i64) -> u64 {
    if v < 0i64 {
        mix(mix(h, 0x9e3779b97f4a7c15u64), (-(v + 1i64)).to_u64())
    } else {
        mix(h, v.to_u64())
    }
}

fn read_jpeg_id(c: JpegComp) -> u64 {
    mix_i64(c.id.to_u64(), c.dc_pred.to_i64())
}

fn bump_u8(mut x: u8, delta: u8) {
    x = x.wrapping_add(delta)
}

fn sum_bytes(b: [u8; 4]) -> u64 {
    b[0].to_u64() + b[1].to_u64() * 3u64 + b[2].to_u64() * 7u64 + b[3].to_u64() * 13u64
}

fn mk_jpeg(c: u32) -> JpegComp {
    JpegComp {
        id: (c + 1u32).to_u8(),
        h_samp: 1u8,
        v_samp: 1u8,
        tq: (c + 3u32).to_u8(),
        td: (c * 2u32).to_u8(),
        ta: (c + 5u32).to_u8(),
        dc_pred: (c.to_i32() * 17 - 100),
    }
}

pub fn jpeg_bug816() -> u64 {
    let z = JpegComp { id: 0u8, h_samp: 0u8, v_samp: 0u8, tq: 0u8, td: 0u8, ta: 0u8, dc_pred: 0 }
    let mut comps: [JpegComp; 4] = [z, z, z, z]
    for c in 0u32..4u32 {
        comps[c] = mk_jpeg(c)
    }
    let d0 = comps[0].id.to_u64()
    let d1 = comps[1].id.to_u64()
    let d2 = comps[2].id.to_u64()
    let d3 = comps[3].id.to_u64()
    let mut h = d0 | (d1 << 8u32) | (d2 << 16u32) | (d3 << 24u32)
    for c in 0u32..4u32 {
        h = mix(h, comps[c].id.to_u64())
        h = mix(h, comps[c].h_samp.to_u64())
        h = mix(h, comps[c].v_samp.to_u64())
        h = mix(h, comps[c].tq.to_u64())
        h = mix(h, comps[c].td.to_u64())
        h = mix(h, comps[c].ta.to_u64())
        h = mix_i64(h, comps[c].dc_pred.to_i64())
    }
    h
}

pub fn layouts_and_updates() -> u64 {
    let mut h = 14695981039346656037u64

    let z_pad = PadU8I64 { a: 0u8, b: 0i64, c: 0u8 }
    let mut pads: [PadU8I64; 5] = [z_pad, z_pad, z_pad, z_pad, z_pad]
    for i in 0u32..5u32 {
        pads[i] = PadU8I64 {
            a: (i * 13u32 + 7u32).to_u8(),
            b: (i.to_i64() * -1234567890123i64) + 99i64,
            c: (200u32 - i * 19u32).to_u8(),
        }
    }
    pads[2].a = 251u8
    pads[3].b = 7777777777777i64
    pads[1].c = 173u8
    let copied = pads[2]
    pads[4] = copied
    for i in 0u32..5u32 {
        h = mix(h, pads[i].a.to_u64())
        h = mix_i64(h, pads[i].b)
        h = mix(h, pads[i].c.to_u64())
    }
    h = mix(h, pads[0].a.to_u64())
    h = mix(h, pads[4].a.to_u64())
    h = mix_i64(h, pads[4].b)
    h = mix(h, pads[4].c.to_u64())

    let z_u16 = PadU16I32 { a: 0u16, b: 0, c: 0u8, d: 0u16 }
    let mut u16s: [PadU16I32; 4] = [z_u16, z_u16, z_u16, z_u16]
    for i in 0u32..4u32 {
        u16s[i] = PadU16I32 {
            a: (500u32 + i * 777u32).to_u16(),
            b: -9000 + i.to_i32() * 3333,
            c: (90u32 + i * 31u32).to_u8(),
            d: (60000u32 + i * 111u32).to_u16(),
        }
    }
    for i in 0u32..4u32 {
        h = mix(h, u16s[i].a.to_u64())
        h = mix_i64(h, u16s[i].b.to_i64())
        h = mix(h, u16s[i].c.to_u64())
        h = mix(h, u16s[i].d.to_u64())
    }

    let z_fb = MixedFloatBool { a: 0u8, b: 0.0f64, c: false, d: 0u16, e: 0i64 }
    let mut fbs: [MixedFloatBool; 3] = [z_fb, z_fb, z_fb]
    for i in 0u32..3u32 {
        fbs[i] = MixedFloatBool {
            a: (42u32 + i * 70u32).to_u8(),
            b: 1.5f64 + i.to_f64() * 2.25f64,
            c: (i % 2u32) == 0u32,
            d: (1025u32 + i * 4099u32).to_u16(),
            e: -42i64 * (i.to_i64() + 1i64),
        }
    }
    for i in 0u32..3u32 {
        h = mix(h, fbs[i].a.to_u64())
        h = mix(h, fbs[i].b.to_bits())
        h = mix(h, if fbs[i].c { 1u64 } else { 0u64 })
        h = mix(h, fbs[i].d.to_u64())
        h = mix_i64(h, fbs[i].e)
    }

    let z_sn = SignedNarrow { a: 0i8, b: 0i16, c: 0u8, d: 0u64 }
    let mut sns: [SignedNarrow; 4] = [z_sn, z_sn, z_sn, z_sn]
    for i in 0u32..4u32 {
        sns[i] = SignedNarrow {
            a: (-17 - i.to_i32() * 20).to_i8(),
            b: (-1234 + i.to_i32() * 900).to_i16(),
            c: (250u32 - i * 40u32).to_u8(),
            d: 999999999999u64 + i.to_u64() * 12345u64,
        }
    }
    for i in 0u32..4u32 {
        h = mix_i64(h, sns[i].a.to_i64())
        h = mix_i64(h, sns[i].b.to_i64())
        h = mix(h, sns[i].c.to_u64())
        h = mix(h, sns[i].d)
    }

    let z_odd = Odd3 { a: 0u8, b: 0u8, c: 0u8 }
    let mut odds: [Odd3; 6] = [z_odd, z_odd, z_odd, z_odd, z_odd, z_odd]
    for i in 0u32..6u32 {
        odds[i] = Odd3 {
            a: (i * 11u32 + 1u32).to_u8(),
            b: (i * 23u32 + 2u32).to_u8(),
            c: (i * 37u32 + 3u32).to_u8(),
        }
    }
    for i in 0u32..6u32 {
        h = mix(h, odds[i].a.to_u64() | (odds[i].b.to_u64() << 8u32) | (odds[i].c.to_u64() << 16u32))
    }

    let z_tp = TrailPad { a: 0, b: 0u8 }
    let mut tps: [TrailPad; 4] = [z_tp, z_tp, z_tp, z_tp]
    for i in 0u32..4u32 {
        tps[i] = TrailPad { a: 100000 + i.to_i32() * 7, b: (200u32 + i * 11u32).to_u8() }
    }
    for i in 0u32..4u32 {
        h = mix_i64(h, tps[i].a.to_i64())
        h = mix(h, tps[i].b.to_u64())
    }
    h
}

pub fn nested_and_borrows() -> u64 {
    let mut h = 14695981039346656037u64
    let z = Outer {
        tag: 0u8,
        inner: mk_jpeg(0u32),
        bytes: [1u8, 2u8, 3u8, 4u8],
        tail: 0i64,
    }
    let mut outers: [Outer; 4] = [z, z, z, z]
    for i in 0u32..4u32 {
        outers[i] = Outer {
            tag: (i * 41u32 + 5u32).to_u8(),
            inner: mk_jpeg(i),
            bytes: [(i + 10u32).to_u8(), (i + 20u32).to_u8(), (i + 30u32).to_u8(), (i + 40u32).to_u8()],
            tail: -5000i64 * (i.to_i64() + 1i64),
        }
    }
    outers[1].bytes[2] = 222u8
    outers[2].inner.id = 99u8
    outers[3].inner = mk_jpeg(9u32)
    bump_u8(mut outers[1].inner.id, 5u8)
    for i in 0u32..4u32 {
        h = mix(h, outers[i].tag.to_u64())
        h = mix(h, read_jpeg_id(outers[i].inner))
        h = mix(h, sum_bytes(outers[i].bytes))
        h = mix(h, outers[i].bytes[i].to_u64())
        h = mix_i64(h, outers[i].tail)
    }
    let mut nc: [NonCopyMixed; 3] = [
        NonCopyMixed { tag: 1u8, val: 100i64, flag: 10u16 },
        NonCopyMixed { tag: 2u8, val: -200i64, flag: 20u16 },
        NonCopyMixed { tag: 3u8, val: 300i64, flag: 30u16 },
    ]
    for i in 0u32..3u32 {
        nc[i].tag = (50u32 + i * 7u32).to_u8()
        nc[i].flag = (1000u32 + i * 333u32).to_u16()
    }
    for i in 0u32..3u32 {
        h = mix(h, nc[i].tag.to_u64())
        h = mix_i64(h, nc[i].val)
        h = mix(h, nc[i].flag.to_u64())
    }

    let z_al = AliasedNested {
        tag: 0u8,
        grid: [[0u8, 0u8, 0u8, 0u8], [0u8, 0u8, 0u8, 0u8]],
        sum: 0i64,
    }
    let mut als: [AliasedNested; 3] = [z_al, z_al, z_al]
    for i in 0u32..3u32 {
        als[i] = AliasedNested {
            tag: (i + 77u32).to_u8(),
            grid: [
                [(i + 1u32).to_u8(), (i + 2u32).to_u8(), (i + 3u32).to_u8(), (i + 4u32).to_u8()],
                [(i + 5u32).to_u8(), (i + 6u32).to_u8(), (i + 7u32).to_u8(), (i + 8u32).to_u8()],
            ],
            sum: i.to_i64() * 999i64,
        }
    }
    for i in 0u32..3u32 {
        h = mix(h, als[i].tag.to_u64())
        h = mix(h, als[i].grid[0][1].to_u64())
        h = mix(h, als[i].grid[1][2].to_u64())
        h = mix_i64(h, als[i].sum)
    }
    h
}

pub fn lengths_one_to_eight() -> u64 {
    let z = mk_jpeg(0u32)
    let mut h = 14695981039346656037u64
    let mut a1: [JpegComp; 1] = [z]
    for i in 0u32..1u32 { a1[i] = mk_jpeg(i + 1u32) }
    for i in 0u32..1u32 { h = mix(h, read_jpeg_id(a1[i])) }

    let mut a2: [JpegComp; 2] = [z, z]
    for i in 0u32..2u32 { a2[i] = mk_jpeg(i + 2u32) }
    for i in 0u32..2u32 { h = mix(h, read_jpeg_id(a2[i])) }

    let mut a3: [JpegComp; 3] = [z, z, z]
    for i in 0u32..3u32 { a3[i] = mk_jpeg(i + 3u32) }
    for i in 0u32..3u32 { h = mix(h, read_jpeg_id(a3[i])) }

    let mut a4: [JpegComp; 4] = [z, z, z, z]
    for i in 0u32..4u32 { a4[i] = mk_jpeg(i + 4u32) }
    for i in 0u32..4u32 { h = mix(h, read_jpeg_id(a4[i])) }

    let mut a5: [JpegComp; 5] = [z, z, z, z, z]
    for i in 0u32..5u32 { a5[i] = mk_jpeg(i + 5u32) }
    for i in 0u32..5u32 { h = mix(h, read_jpeg_id(a5[i])) }

    let mut a6: [JpegComp; 6] = [z, z, z, z, z, z]
    for i in 0u32..6u32 { a6[i] = mk_jpeg(i + 6u32) }
    for i in 0u32..6u32 { h = mix(h, read_jpeg_id(a6[i])) }

    let mut a7: [JpegComp; 7] = [z, z, z, z, z, z, z]
    for i in 0u32..7u32 { a7[i] = mk_jpeg(i + 7u32) }
    for i in 0u32..7u32 { h = mix(h, read_jpeg_id(a7[i])) }

    let mut a8: [JpegComp; 8] = [z, z, z, z, z, z, z, z]
    for i in 0u32..8u32 { a8[i] = mk_jpeg(i + 8u32) }
    for i in 0u32..8u32 { h = mix(h, read_jpeg_id(a8[i])) }
    h
}
"#;

const EXPORTS: &[&str] = &[
    "jpeg_bug816",
    "layouts_and_updates",
    "nested_and_borrows",
    "lengths_one_to_eight",
];

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compile_mir(width: PointerWidth) -> Module {
    let mut mir = compile_to_mir_for_target("struct_array_parity.slime", SRC, BuildProfile::Release, width)
        .expect("compile to MIR");
    verify_mir(&mut mir).expect("verify MIR");
    mir
}

fn run_wasm(wasm_path: &Path, fn_name: &str) -> u64 {
    let script = format!(
        r#"
const fs = require("fs");
const bytes = fs.readFileSync({path:?});
(async () => {{
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{}});
  const r = instance.exports[{fn_name:?}]();
  console.log(BigInt.asUintN(64, r).toString());
}})();
"#,
        path = wasm_path.to_str().expect("utf8"),
    );
    let out = Command::new("node").arg("-e").arg(script).output().expect("node");
    assert!(
        out.status.success(),
        "node failed for {fn_name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().expect("u64")
}

#[test]
fn struct_array_parity_all_backends() {
    let dir = std::env::temp_dir().join(format!("slime_struct_arr_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let _guard = CleanDir(dir.clone());

    let mir64 = compile_mir(PointerWidth::W64);
    let mut vm = Vm::new(&mir64);
    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default()).expect("Cranelift JIT");

    let mut expected = Vec::new();
    for &name in EXPORTS {
        let vm_val = match vm.call_by_name(name, vec![]).expect("VM run") {
            Value::U64(v) => v,
            other => panic!("unexpected VM value for {name}: {other:?}"),
        };
        let jit_val = match jit.call_by_name(name, vec![]).expect("JIT run") {
            Value::U64(v) => v,
            other => panic!("unexpected JIT value for {name}: {other:?}"),
        };
        assert_eq!(jit_val, vm_val, "Cranelift JIT mismatch vs VM on {name}");
        expected.push((name, vm_val));
    }

    let harness = r#"
#include <stdio.h>
#include <stdint.h>
extern uint64_t jpeg_bug816(void);
extern uint64_t layouts_and_updates(void);
extern uint64_t nested_and_borrows(void);
extern uint64_t lengths_one_to_eight(void);
int main(void) {
  printf("%llu\n%llu\n%llu\n%llu\n",
    (unsigned long long)jpeg_bug816(),
    (unsigned long long)layouts_and_updates(),
    (unsigned long long)nested_and_borrows(),
    (unsigned long long)lengths_one_to_eight());
  return 0;
}
"#;
    let expected_str = expected
        .iter()
        .map(|(_, v)| v.to_string())
        .collect::<Vec<_>>()
        .join("\n");

    for (tag, opt) in [("o0", OptLevel::O0), ("o3", OptLevel::O3)] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            trap_mode: TrapMode::TrapCode,
            tree_shake: true,
            ..Default::default()
        };
        let em = emit_module(&mir64, &opts).expect("emit native LLVM IR");
        let exe = dir.join(format!("parity_{tag}"));
        compile_native(&em.llvm_ir, &exe, &opts, Some(harness)).expect("compile native");
        let out = Command::new(&exe).output().expect("run native");
        assert!(out.status.success(), "native {tag} failed: {out:?}");
        let actual = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert_eq!(actual, expected_str, "LLVM native {tag} mismatch vs VM/JIT");
    }

    let mir32 = compile_mir(PointerWidth::W32);
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: EXPORTS.iter().map(|s| (*s).to_owned()).collect(),
        ..Default::default()
    };
    let w_em = emit_module(&mir32, &w_opts).expect("emit wasm IR");
    let w_path = dir.join("parity.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).expect("compile wasm");
    for (name, exp) in &expected {
        assert_eq!(run_wasm(&w_path, name), *exp, "Wasm32 mismatch vs VM/JIT on {name}");
    }
}
