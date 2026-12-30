//! H09 backend-output identity harness. Runs a representative set of repository
//! `.slime` functions on VM, Cranelift JIT, native LLVM (O0 and O3) and wasm32
//! through Node, and compiles representative repo `@gpu` programs through all
//! Naga shader backends. Every backend result is checked against the VM value and
//! emitted as a deterministic row. Base and split branches must print identical rows.
#![allow(missing_docs, clippy::unwrap_used)]

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{
    compile_source_for_target_with_edition, lower_to_gpu, lower_to_mir_with_profile, verify_mir,
    BuildProfile,
};
use slime_mir::Type;
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for word in h {
        let _ = write!(out, "{word:08x}");
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scalar {
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
}

impl Scalar {
    fn from_type(ty: &Type) -> Option<Self> {
        match ty {
            Type::I32 => Some(Self::I32),
            Type::U32 => Some(Self::U32),
            Type::I64 => Some(Self::I64),
            Type::U64 => Some(Self::U64),
            Type::F32 => Some(Self::F32),
            Type::F64 => Some(Self::F64),
            _ => None,
        }
    }

    fn c_type(self) -> &'static str {
        match self {
            Self::I32 => "int32_t",
            Self::U32 => "uint32_t",
            Self::I64 => "int64_t",
            Self::U64 => "uint64_t",
            Self::F32 => "float",
            Self::F64 => "double",
        }
    }

    fn vm_value(self, seed: u64, arg: usize) -> Value {
        let table = [1u64, 2, 3, 4, 5, 6, 7, 0];
        let x = table[(seed as usize + arg) % table.len()];
        match self {
            Self::I32 => Value::I32(x as i32),
            Self::U32 => Value::U32(x as u32),
            Self::I64 => Value::I64((x * 100_000 + 9) as i64),
            Self::U64 => Value::U64(x * 100_000 + 9),
            Self::F32 => Value::F32((x as f32) * 0.25 + 0.5),
            Self::F64 => Value::F64((x as f64) * 0.25 + 0.5),
        }
    }

    fn encode_vm(self, value: &Value) -> String {
        match (self, value) {
            (Self::I32, Value::I32(x)) => format!("i32:{:08x}", *x as u32),
            (Self::U32, Value::U32(x)) => format!("u32:{x:08x}"),
            (Self::I64, Value::I64(x)) => format!("i64:{:016x}", *x as u64),
            (Self::U64, Value::U64(x)) => format!("u64:{x:016x}"),
            (Self::F32, Value::F32(x)) => format!("f32:{:08x}", x.to_bits()),
            (Self::F64, Value::F64(x)) => format!("f64:{:016x}", x.to_bits()),
            _ => panic!("backend returned {value:?} for {self:?}"),
        }
    }

    fn c_arg(self, seed: u64, arg: usize) -> String {
        let table = [1u64, 2, 3, 4, 5, 6, 7, 0];
        let x = table[(seed as usize + arg) % table.len()];
        match self {
            Self::I32 => format!("((int32_t){x})"),
            Self::U32 => format!("((uint32_t){x}u)"),
            Self::I64 => format!("((int64_t){}LL)", (x * 100_000 + 9) as i64),
            Self::U64 => format!("{}ULL", x * 100_000 + 9),
            Self::F32 => format!("bf32({}u)", ((x as f32) * 0.25 + 0.5).to_bits()),
            Self::F64 => format!("bf64({}ULL)", ((x as f64) * 0.25 + 0.5).to_bits()),
        }
    }

    fn js_arg(self, seed: u64, arg: usize) -> String {
        let table = [1u64, 2, 3, 4, 5, 6, 7, 0];
        let x = table[(seed as usize + arg) % table.len()];
        match self {
            Self::I32 => format!("{x}"),
            Self::U32 => format!("{x}"),
            Self::I64 => format!("{}n", (x * 100_000 + 9) as i64),
            Self::U64 => format!("{}n", x * 100_000 + 9),
            Self::F32 => format!("{:?}", (x as f32) * 0.25 + 0.5),
            Self::F64 => format!("{:?}", (x as f64) * 0.25 + 0.5),
        }
    }
}

#[derive(Clone)]
struct CallSpec {
    file: &'static str,
    func: &'static str,
    seed: u64,
}

const CALLS: &[CallSpec] = &[
    CallSpec { file: "tools/slimefall/cases/00_where_param.slime", func: "f", seed: 0 },
    CallSpec { file: "tools/slimefall/cases/00_float_match.slime", func: "f", seed: 1 },
    CallSpec { file: "tools/slimefall/cases/01_nested_enum.slime", func: "f", seed: 2 },
    CallSpec { file: "tools/slimefall/cases/01_nested_variant.slime", func: "f", seed: 3 },
    CallSpec { file: "tools/slimefall/cases/06_array_len_const.slime", func: "f", seed: 4 },
    CallSpec { file: "tools/slimefall/cases/11_str_len.slime", func: "f", seed: 5 },
    CallSpec { file: "tools/slimefall/cases/11_closure_capture.slime", func: "f", seed: 6 },
    CallSpec { file: "tools/slimefall/cases/14_let_else.slime", func: "f", seed: 7 },
    CallSpec { file: "tools/slimefall/cases/14_local_fn.slime", func: "f", seed: 8 },
    CallSpec { file: "tools/slimefall/cases/15_f32_to_bits.slime", func: "f", seed: 9 },
    CallSpec { file: "tools/slimefall/cases/15_char_to_u32.slime", func: "f", seed: 10 },
    CallSpec { file: "tools/slimefall/cases/15_count_ones.slime", func: "f", seed: 11 },
    CallSpec { file: "tools/slimefall/cases/15_leading_zeros.slime", func: "f", seed: 12 },
    CallSpec { file: "examples/01_hello_math.slime", func: "clamp_gain", seed: 13 },
    CallSpec { file: "examples/01_hello_math.slime", func: "hash_mix", seed: 14 },
    CallSpec { file: "examples/03_audio_synth.slime", func: "sample_to_pcm16_clamped", seed: 15 },
    CallSpec { file: "apps/slime_shop/catalog/src/lib.slime", func: "catalog_sku", seed: 16 },
    CallSpec { file: "apps/slime_shop/catalog/src/lib.slime", func: "opening_stock", seed: 17 },
    CallSpec { file: "apps/slime_shop/catalog/src/lib.slime", func: "price_cents", seed: 18 },
    CallSpec { file: "apps/slime_shop/payments/src/lib.slime", func: "checkout_status", seed: 19 },
    CallSpec { file: "packages/varint_wire/src/lib.slime", func: "zigzag_encode", seed: 20 },
    CallSpec { file: "packages/varint_wire/src/lib.slime", func: "zigzag_decode", seed: 21 },
    CallSpec { file: "packages/crc_hash/src/lib.slime", func: "mix_hash64", seed: 22 },
    CallSpec { file: "packages/retry_backoff/src/lib.slime", func: "backoff_delay_ms", seed: 23 },
    CallSpec { file: "apps/apex_vela/core/src/lib.slime", func: "hash2", seed: 24 },
    CallSpec { file: "apps/apex_vela/core/src/lib.slime", func: "sat", seed: 25 },
    CallSpec { file: "apps/apex_vela/core/src/lib.slime", func: "lerpf", seed: 26 },
    CallSpec { file: "apps/apex_vela/core/src/lib.slime", func: "sstep", seed: 27 },
    CallSpec { file: "apps/apex_vela/core/src/lib.slime", func: "fl_i", seed: 28 },
    CallSpec { file: "apps/apex_vela/core/src/lib.slime", func: "fu", seed: 29 },
    CallSpec { file: "apps/apex_vela/core/src/lib.slime", func: "toward", seed: 30 },
    CallSpec { file: "apps/apex_vela/core/src/lib.slime", func: "signf", seed: 31 },
    CallSpec { file: "apps/apex_vela/core/src/lib.slime", func: "crom", seed: 32 },
];

const GPU_FILES: &[&str] = &[
    "examples/02_particle_arena.slime",
    "apps/slime_synth/main.slime",
    "apps/slime_asteroids/main.slime",
];

fn hex_f32() -> &'static str {
    "const bf=new ArrayBuffer(8); const f32v=new Float32Array(bf); const u32v=new Uint32Array(bf); const f64v=new Float64Array(bf); const u64v=new BigUint64Array(bf);\n"
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = fs::canonicalize(root).expect("canonical repo root");
    let mut rows: Vec<(&'static str, &'static str, &str, String)> = Vec::new();

    let mut files: Vec<&str> = CALLS.iter().map(|c| c.file).collect();
    files.sort_unstable();
    files.dedup();

    for file in files {
        let src = fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("read {file}: {e}"));
        let mir64 = {
            let (hir, check) =
                compile_source_for_target_with_edition(&src, PointerWidth::W64, Edition::V05)
                    .unwrap_or_else(|d| panic!("compile {file}: {d:?}"));
            let mut m = lower_to_mir_with_profile(file, &hir, &check, BuildProfile::Dev)
                .unwrap_or_else(|d| panic!("lower {file}: {d:?}"));
            verify_mir(&mut m).unwrap_or_else(|d| panic!("verify {file}: {d:?}"));
            m
        };
        let mir32 = {
            let (hir, check) =
                compile_source_for_target_with_edition(&src, PointerWidth::W32, Edition::V05)
                    .unwrap_or_else(|d| panic!("compile w32 {file}: {d:?}"));
            let mut m = lower_to_mir_with_profile(file, &hir, &check, BuildProfile::Dev)
                .unwrap_or_else(|d| panic!("lower w32 {file}: {d:?}"));
            verify_mir(&mut m).unwrap_or_else(|d| panic!("verify w32 {file}: {d:?}"));
            m
        };

        let specs: Vec<&CallSpec> = CALLS.iter().filter(|c| c.file == file).collect();
        let mut sigs = Vec::new();
        let mut harness_decls = String::new();
        let mut harness_body = String::new();
        let mut js_body = String::new();
        for spec in &specs {
            let f = mir64
                .func_by_name(spec.func)
                .unwrap_or_else(|| panic!("{file} missing {}", spec.func))
                .clone();
            if f.param_count != f.param_locals().len() {
                panic!("{file}::{} unexpected parameter layout", spec.func);
            }
            let params: Vec<Scalar> = f
                .param_locals()
                .iter()
                .map(|p| Scalar::from_type(&p.ty).unwrap_or_else(|| panic!("{file}::{} unsupported param {:?}", spec.func, p.ty)))
                .collect();
            let ret = Scalar::from_type(&f.ret_ty)
                .unwrap_or_else(|| panic!("{file}::{} unsupported return {:?}", spec.func, f.ret_ty));
            let decl_args = if params.is_empty() {
                "void".to_owned()
            } else {
                params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| format!("{} a{i}", p.c_type()))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            harness_decls.push_str(&format!("extern {} {}({});\n", ret.c_type(), spec.func, decl_args));
            let call_args = params
                .iter()
                .enumerate()
                .map(|(i, p)| p.c_arg(spec.seed, i))
                .collect::<Vec<_>>()
                .join(", ");
            let id = spec.seed;
            let c_fmt = match ret {
                Scalar::F32 => format!("printf(\"{id}|%08x\\n\", f32_bits({}({})));", spec.func, call_args),
                Scalar::F64 => format!("printf(\"{id}|%016llx\\n\", (unsigned long long)f64_bits({}({})));", spec.func, call_args),
                Scalar::I32 | Scalar::U32 => format!("printf(\"{id}|%08x\\n\", (uint32_t){}({}));", spec.func, call_args),
                Scalar::I64 | Scalar::U64 => format!("printf(\"{id}|%016llx\\n\", (unsigned long long){}({}));", spec.func, call_args),
            };
            harness_body.push_str(&format!("    {c_fmt}\n"));
            let js_call_args = params
                .iter()
                .enumerate()
                .map(|(i, p)| p.js_arg(spec.seed, i))
                .collect::<Vec<_>>()
                .join(", ");
            let js_stmt = match ret {
                Scalar::F32 => format!(
                    "f32v[0] = ex.{}({js_call_args}); console.log(\"{id}|\" + u32v[0].toString(16).padStart(8,\"0\"));",
                    spec.func
                ),
                Scalar::F64 => format!(
                    "f64v[0] = ex.{}({js_call_args}); console.log(\"{id}|\" + u64v[0].toString(16).padStart(16,\"0\"));",
                    spec.func
                ),
                Scalar::I32 | Scalar::U32 => format!(
                    "{{ const v = ex.{}({js_call_args}); console.log(\"{id}|\" + (Number(v) >>> 0).toString(16).padStart(8,\"0\")); }}",
                    spec.func
                ),
                Scalar::I64 | Scalar::U64 => format!(
                    "{{ const v = BigInt.asUintN(64, ex.{}({js_call_args})); console.log(\"{id}|\" + v.toString(16).padStart(16,\"0\")); }}",
                    spec.func
                ),
            };
            js_body.push_str(&format!("{js_stmt}\n"));
            sigs.push((spec, params, ret));
        }

        // VM
        let mut vm = Vm::new(&mir64);
        for (spec, params, ret) in &sigs {
            let args = params
                .iter()
                .enumerate()
                .map(|(i, p)| p.vm_value(spec.seed, i))
                .collect::<Vec<_>>();
            let value = vm
                .call_by_name(spec.func, args)
                .unwrap_or_else(|e| panic!("vm {file}::{}: {e:?}", spec.func));
            let enc = ret.encode_vm(&value);
            rows.push((spec.file, spec.func, "vm", enc));
        }
        // JIT
        let mut jit = LiveSession::new(
            mir64.clone(),
            JitOptions { verify_mode: VerifyMode::Structural, verify_memory: true, ..Default::default() },
        )
        .unwrap_or_else(|e| panic!("jit {file}: {e:?}"));
        for (spec, params, ret) in &sigs {
            let args = params
                .iter()
                .enumerate()
                .map(|(i, p)| p.vm_value(spec.seed, i))
                .collect::<Vec<_>>();
            let value = jit
                .call_by_name(spec.func, args)
                .unwrap_or_else(|e| panic!("jit {file}::{}: {e:?}", spec.func));
            let enc = ret.encode_vm(&value);
            rows.push((spec.file, spec.func, "jit", enc));
        }

        let harness_src = format!(
            "#include <stdint.h>\n#include <stdio.h>\n#include <string.h>\n\
             static uint32_t f32_bits(float x){{uint32_t b;memcpy(&b,&x,4);return b;}}\n\
             static uint64_t f64_bits(double x){{uint64_t b;memcpy(&b,&x,8);return b;}}\n\
             static float bf32(uint32_t b){{float x;memcpy(&x,&b,4);return x;}}\n\
             static double bf64(uint64_t b){{double x;memcpy(&x,&b,8);return x;}}\n\
             {harness_decls}int main(void){{\n{harness_body}    return 0;\n}}\n"
        );
        // Native LLVM O0 and O3
        for opt in [OptLevel::O0, OptLevel::O3] {
            let opts = CodegenOptions { target: Target::Native, opt_level: opt, ..Default::default() };
            let ir = emit_module(&mir64, &opts)
                .unwrap_or_else(|e| panic!("emit native {opt:?} {file}: {e:?}"));
            let out_bin = std::env::temp_dir()
                .join(format!("slime_h09_backend_{}_{}_{}", std::process::id(), file.replace(['/', '.'], "_"), format!("{opt:?}").to_lowercase()));
            let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(&harness_src))
                .unwrap_or_else(|e| panic!("compile native {opt:?} {file}: {e:?}"));
            let r = Command::new(&bin.path).output().expect("run native");
            let _ = fs::remove_file(&bin.path);
            assert!(r.status.success(), "native {opt:?} {file} failed: {:?} {}", r.status, String::from_utf8_lossy(&r.stderr));
            let out = String::from_utf8_lossy(&r.stdout);
            let mut got: Vec<String> = out.lines().map(|l| l.split('|').nth(1).unwrap().to_owned()).collect();
            if got.len() != sigs.len() {
                panic!("native {opt:?} {file} produced {} rows, expected {}", got.len(), sigs.len());
            }
            for (spec, _params, ret) in &sigs {
                let value = got.remove(0);
                let prefix = match ret {
                    Scalar::I32 => "i32:", Scalar::U32 => "u32:", Scalar::I64 => "i64:", Scalar::U64 => "u64:", Scalar::F32 => "f32:", Scalar::F64 => "f64:",
                };
                let enc = format!("{prefix}{value}");
                let vm_enc = rows.iter().find(|(f, n, b, _)| *f == spec.file && *n == spec.func && *b == "vm").map(|(_, _, _, v)| v.clone()).unwrap();
                assert_eq!(enc, vm_enc, "native {opt:?} {file}::{}", spec.func);
                rows.push((spec.file, spec.func, if opt == OptLevel::O0 { "native-o0" } else { "native-o3" }, enc));
            }
        }

        // wasm32 via Node
        let w_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O3, ..Default::default() };
        let w_ir = emit_module(&mir32, &w_opts)
            .unwrap_or_else(|e| panic!("emit wasm {file}: {e:?}"));
        let w_dir = std::env::temp_dir().join(format!("slime_h09_backend_wasm_{}_{}", std::process::id(), file.replace(['/', '.'], "_")));
        let _ = fs::remove_dir_all(&w_dir);
        fs::create_dir_all(&w_dir).expect("mkdir wasm");
        let w_path = w_dir.join("mod.wasm");
        let wasm = compile_wasm(&w_ir.llvm_ir, &w_path, &w_opts)
            .unwrap_or_else(|e| panic!("compile wasm {file}: {e:?}"));
        let js = format!(
            "const fs = require('fs');\n{hex}const bytes = fs.readFileSync({:?});\nWebAssembly.instantiate(bytes, {{}}).then(({{instance}}) => {{ const ex = instance.exports;\n{js_body}}}).catch((e) => {{ console.error(e); process.exit(1); }});\n",
            wasm.path.to_string_lossy(), hex = hex_f32()
        );
        let node = Command::new("node").args(["-e", &js]).output().expect("run node");
        let _ = fs::remove_dir_all(&w_dir);
        assert!(node.status.success(), "wasm {file} failed: {:?} {}", node.status, String::from_utf8_lossy(&node.stderr));
        let out = String::from_utf8_lossy(&node.stdout);
        let mut got: Vec<String> = out.lines().map(|l| l.split('|').nth(1).unwrap().to_owned()).collect();
        if got.len() != sigs.len() {
            panic!("wasm {file} produced {} rows, expected {}", got.len(), sigs.len());
        }
        for (spec, _params, ret) in &sigs {
            let value = got.remove(0);
            let prefix = match ret {
                Scalar::I32 => "i32:", Scalar::U32 => "u32:", Scalar::I64 => "i64:", Scalar::U64 => "u64:", Scalar::F32 => "f32:", Scalar::F64 => "f64:",
            };
            let enc = format!("{prefix}{value}");
            let vm_enc = rows.iter().find(|(f, n, b, _)| *f == spec.file && *n == spec.func && *b == "vm").map(|(_, _, _, v)| v.clone()).unwrap();
            assert_eq!(enc, vm_enc, "wasm {file}::{}", spec.func);
            rows.push((spec.file, spec.func, "wasm32", enc));
        }
    }

    // GPU backend compilation outputs for representative repo shaders.
    for file in GPU_FILES {
        let src = fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("read {file}: {e}"));
        let (hir, check) = compile_source_for_target_with_edition(&src, PointerWidth::W64, Edition::V05)
            .unwrap_or_else(|d| panic!("compile gpu {file}: {d:?}"));
        let gpu = lower_to_gpu(file, &hir, &check).unwrap_or_else(|d| panic!("lower gpu {file}: {d:?}"));
        let bundle = compile_gpu_module(&gpu, &BackendLimits::default(), &CompileOptions::default())
            .unwrap_or_else(|e| panic!("compile gpu {file}: {e:?}"));
        let mut text = String::new();
        let _ = write!(
            text,
            "wgsl:{}\nspirv:{:?}\nmsl:{}\nhlsl:{}\nmsl_entries:{:?}\nhlsl_entries:{:?}",
            bundle.shaders.wgsl,
            bundle.shaders.spirv_words,
            bundle.shaders.msl,
            bundle.shaders.hlsl,
            bundle.shaders.msl_entry_names,
            bundle.shaders.hlsl_entry_names
        );
        rows.push((file, "gpu", "gpu", sha256_hex(text.as_bytes())));
    }

    let mut body = String::new();
    for (file, func, backend, value) in &rows {
        let _ = writeln!(body, "{backend} {file} {func} {value}");
    }
    print!("{body}");
    eprintln!("rows={} sha256={}", rows.len(), sha256_hex(body.as_bytes()));
}
