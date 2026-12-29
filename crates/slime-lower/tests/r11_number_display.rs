//! R11: portable number display. One shortest round-trip printer shared by
//! interpolation and direct display across VM, Cranelift JIT, native LLVM and
//! freestanding wasm32, plus explicit fixed precision, layout, signed zero,
//! subnormals, nonfinite values and signed integer radix width.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::Edition;
use slime_vm::{Value, Vm, VmConfig};

fn compile_checked(name: &str, src: &str, width: PointerWidth) -> slime_mir::Module {
    let mut m =
        compile_to_mir_for_target_with_edition(name, src, BuildProfile::Dev, width, Edition::V05)
            .unwrap_or_else(|d| panic!("{name} lower: {d:#?}"));
    verify_mir(&mut m).unwrap_or_else(|d| panic!("{name} verify: {d:#?}"));
    m
}

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("slime_r11_{label}_{}_{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn host_mjs_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("slime-rt-web")
        .join("slime_host.mjs")
}

fn file_url(path: &Path) -> String {
    let canonical = path.canonicalize().expect("canonical path");
    let text = canonical.to_string_lossy();
    #[cfg(windows)]
    let path = {
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/");
        if text.starts_with('/') { text } else { format!("/{text}") }
    };
    #[cfg(not(windows))]
    let path = text.into_owned();
    let mut url = String::from("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            url.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}

fn run_native_stdout(mir: &slime_mir::Module) -> String {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native IR");
    let renamed = emitted
        .llvm_ir
        .replace("define void @main(", "define void @__slime_user_main(");
    let harness =
        "extern void __slime_user_main(void);\nint main(void) { __slime_user_main(); return 0; }\n";
    let dir = unique_tmp("native");
    let bin = dir.join("print_bin");
    compile_native(&renamed, &bin, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&bin).output().expect("run native bin");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "native failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn run_wasm_stdout(mir: &slime_mir::Module) -> String {
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["main".to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit wasm IR");
    let dir = unique_tmp("wasm");
    let wasm = dir.join("print.wasm");
    compile_wasm(&emitted.llvm_ir, &wasm, &opts).expect("compile wasm");
    let driver = dir.join("run.mjs");
    let host_url = file_url(&host_mjs_path());
    fs::write(
        &driver,
        format!(
            "import fs from 'node:fs';\n\
             import {{ loadSlimeWasm }} from '{host_url}';\n\
             let out = '';\n\
             const bytes = fs.readFileSync(process.argv[2]);\n\
             const mod = await loadSlimeWasm(bytes, {{ onPrint: (s) => {{ out += s; }} }});\n\
             mod.call('main');\n\
             process.stdout.write(out);\n"
        ),
    )
    .expect("write driver");
    let out = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
        .output()
        .expect("run node wasm");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "wasm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn vm_for(mir: &slime_mir::Module) -> Vm<'_> {
    Vm::with_config(
        mir,
        VmConfig {
            max_steps: 4_000_000_000,
            ..VmConfig::default()
        },
    )
}

fn run_main_stdout(mir: &slime_mir::Module, width: PointerWidth) -> String {
    let mut vm = vm_for(mir);
    vm.call_by_name("main", vec![]).expect("vm main");
    let vm_out = vm.take_stdout();
    let mut jit = LiveSession::new(
        mir.clone(),
        JitOptions {
            opt_level: "none",
            ..JitOptions::default()
        },
    )
    .expect("jit");
    jit.call_by_name("main", vec![]).expect("jit main");
    let jit_out = jit.take_stdout();
    assert_eq!(vm_out, jit_out, "vm/jit stdout mismatch");
    let native = run_native_stdout(mir);
    assert_eq!(vm_out, native, "vm/native stdout mismatch");
    if width == PointerWidth::W32 {
        let wasm = run_wasm_stdout(mir);
        assert_eq!(vm_out, wasm, "vm/wasm stdout mismatch");
    }
    vm_out
}

/// Independent shortest decimal digits via Rust's scientific formatter and parser.
fn shortest_ref_f64(x: f64) -> String {
    let bits = x.to_bits();
    let neg = (bits >> 63) != 0;
    let ebits = ((bits >> 52) & 0x7ff) as u32;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    if ebits == 0x7ff {
        if frac != 0 {
            return "NaN".to_owned();
        }
        return if neg {
            "-Inf".to_owned()
        } else {
            "Inf".to_owned()
        };
    }
    let mag = if neg { -x } else { x };
    if mag == 0.0 {
        return if neg { "-0".to_owned() } else { "0".to_owned() };
    }
    let (digits, p) = shortest_digits_f64(mag);
    let text = render_short(!neg, &digits, p);
    assert_eq!(
        text.parse::<f64>()
            .expect("reference text parses")
            .to_bits(),
        bits,
        "independent reference does not round-trip {text}"
    );
    text
}

fn shortest_digits_f64(x: f64) -> (String, i32) {
    for d in 1..=17usize {
        let s = format!("{:.*e}", d - 1, x);
        if s.parse::<f64>().expect("parse").to_bits() != x.to_bits() {
            continue;
        }
        let (mant, exp) = s.split_once('e').expect("exponent");
        let digits: String = mant.chars().filter(|c| *c != '.').collect();
        let digits = digits.trim_end_matches('0');
        let digits = if digits.is_empty() { "0" } else { digits };
        return (digits.to_owned(), exp.parse().expect("exp"));
    }
    panic!("no shortest f64 digits for {x:?}");
}

fn shortest_ref_f32(x: f32) -> String {
    let bits = x.to_bits();
    let neg = (bits >> 31) != 0;
    let ebits = (bits >> 23) & 0xff;
    let frac = bits & 0x007f_ffff;
    if ebits == 0xff {
        if frac != 0 {
            return "NaN".to_owned();
        }
        return if neg {
            "-Inf".to_owned()
        } else {
            "Inf".to_owned()
        };
    }
    let mag = if neg { -x } else { x };
    if mag == 0.0 {
        return if neg { "-0".to_owned() } else { "0".to_owned() };
    }
    for d in 1..=9usize {
        let s = format!("{:.*e}", d - 1, mag);
        if s.parse::<f32>().expect("parse").to_bits() != mag.to_bits() {
            continue;
        }
        let (mant, exp) = s.split_once('e').expect("exponent");
        let digits: String = mant.chars().filter(|c| *c != '.').collect();
        let digits = digits.trim_end_matches('0');
        let digits = if digits.is_empty() { "0" } else { digits };
        let text = render_short(!neg, digits, exp.parse().expect("exp"));
        assert_eq!(
            text.parse::<f32>()
                .expect("reference text parses")
                .to_bits(),
            bits,
            "independent f32 reference does not round-trip {text}"
        );
        return text;
    }
    panic!("no shortest f32 digits for {x:?}");
}

fn render_short(positive: bool, digits: &str, p: i32) -> String {
    let mut out = String::new();
    if !positive {
        out.push('-');
    }
    let d: Vec<char> = digits.chars().collect();
    if (-6..=20).contains(&p) {
        if p >= 0 {
            let point = (p + 1) as usize;
            if d.len() <= point {
                out.extend(d.iter());
                for _ in d.len()..point {
                    out.push('0');
                }
            } else {
                for (i, ch) in d.iter().enumerate() {
                    if i == point {
                        out.push('.');
                    }
                    out.push(*ch);
                }
            }
        } else {
            out.push_str("0.");
            for _ in 0..(-p - 1) {
                out.push('0');
            }
            out.extend(d.iter());
        }
    } else {
        out.push(d[0]);
        if d.len() > 1 {
            out.push('.');
            out.extend(d[1..].iter());
        }
        out.push('e');
        out.push_str(&p.to_string());
    }
    out
}

fn fixed_ref_f64(x: f64, prec: u32) -> String {
    if x.is_nan() {
        return "NaN".to_owned();
    }
    if x.is_infinite() {
        return if x < 0.0 {
            "-Inf".to_owned()
        } else {
            "Inf".to_owned()
        };
    }
    format!("{:.*}", prec as usize, x)
}

fn fixed_ref_f32(x: f32, prec: u32) -> String {
    if x.is_nan() {
        return "NaN".to_owned();
    }
    if x.is_infinite() {
        return if x < 0.0 {
            "-Inf".to_owned()
        } else {
            "Inf".to_owned()
        };
    }
    format!("{:.*}", prec as usize, x)
}

const HASH_INIT: u64 = 14695981039346656037;
const HASH_PRIME: u64 = 1099511628211;
const SPLITMIX_STEP: u64 = 0x9e37_79b9_7f4a_7c15;

fn mix_hash(h: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *h = (*h ^ u64::from(*b)).wrapping_mul(HASH_PRIME);
    }
    *h = (*h ^ 10).wrapping_mul(HASH_PRIME);
}

fn next_state(state: &mut u64) -> u64 {
    *state = state.wrapping_add(SPLITMIX_STEP);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn ref_hash_short_f64(seed: u64, count: u64) -> u64 {
    let mut state = seed;
    let mut h = HASH_INIT;
    for _ in 0..count {
        let bits = next_state(&mut state);
        let s = shortest_ref_f64(f64::from_bits(bits));
        mix_hash(&mut h, s.as_bytes());
    }
    h
}

fn ref_hash_short_f32(seed: u64, count: u64) -> u64 {
    let mut state = seed;
    let mut h = HASH_INIT;
    for _ in 0..count {
        let bits = (next_state(&mut state) & 0xffff_ffff) as u32;
        let s = shortest_ref_f32(f32::from_bits(bits));
        mix_hash(&mut h, s.as_bytes());
    }
    h
}

fn bit_list_f64() -> Vec<u64> {
    let mut vals = vec![
        0x0000_0000_0000_0000,
        0x8000_0000_0000_0000,
        0x0000_0000_0000_0001,
        0x8000_0000_0000_0001,
        0x000f_ffff_ffff_ffff,
        0x800f_ffff_ffff_ffff,
        0x0010_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x3ff8_0000_0000_0000,
        0x3fd5_5555_5555_5555,
        0x3fe6_cccc_cccc_cccd,
        0x4009_0000_0000_0000,
        0x4023_f333_3333_3333,
        0x43cc_0000_0000_0000,
        0x42e0_a801_3726_ffc4,
        0x7fe3_ffff_ffff_ffff,
        0x7fe6_6666_6666_6667,
        0x7fef_ffff_ffff_ffff,
        0xffef_ffff_ffff_ffff,
        0x7ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x7ff8_0000_0000_0000,
        0xfff8_0000_0000_0000,
        0x7ff0_0000_0000_0001,
        0xfff8_0000_0000_0042,
    ];
    for text in [
        "1e-7", "-1e-7", "1e-6", "-1e-6", "0.001", "19.995", "1e18", "1e20", "-1e20", "1e21",
        "1e300",
    ] {
        let x: f64 = text.parse().expect("valid f64 edge literal");
        let bits = x.to_bits();
        if !vals.contains(&bits) {
            vals.push(bits);
        }
    }
    // Exact powers of two exercise the asymmetric lower rounding boundary.
    for exp in [-1022i64, -52, -10, -1, 0, 1, 2, 10, 52, 1023] {
        let bits = ((exp + 1023) as u64) << 52;
        if !vals.contains(&bits) {
            vals.push(bits);
        }
    }
    for bits in [
        0x3fef_ffff_ffff_ffffu64,
        0x4010_0000_0000_0000,
        0x4340_0000_0000_0000,
    ] {
        if !vals.contains(&bits) {
            vals.push(bits);
        }
    }
    vals
}

fn bit_list_f32() -> Vec<u32> {
    let mut vals = vec![
        0x0000_0000,
        0x8000_0000,
        0x0000_0001,
        0x8000_0001,
        0x007f_ffff,
        0x807f_ffff,
        0x0080_0000,
        0x3f80_0000,
        0x3fc0_0000,
        0x3ea8_f5c3,
        0x3fd4_cccc,
        0x3f91_6872,
        0x7f7f_ffff,
        0xff7f_ffff,
        0x7f80_0000,
        0xff80_0000,
        0x7fc0_0000,
        0xffc0_0000,
        0x7f80_0001,
        0xffc0_0042,
    ];
    for text in [
        "1e-7", "-1e-7", "1e-6", "0.001", "19.995", "3.14", "1e20", "1e21", "1e37",
    ] {
        let x: f32 = text.parse().expect("valid f32 edge literal");
        let bits = x.to_bits();
        if !vals.contains(&bits) {
            vals.push(bits);
        }
    }
    for exp in [-126i64, -23, -1, 0, 1, 2, 23, 127] {
        let bits = ((exp + 127) as u32) << 23;
        if !vals.contains(&bits) {
            vals.push(bits);
        }
    }
    for bits in [0x3f7f_ffffu32, 0x4000_0000, 0x4120_0000] {
        if !vals.contains(&bits) {
            vals.push(bits);
        }
    }
    vals
}

#[test]
fn r11_first_float_in_a_branch() {
    let src = r#"
fn layout(x: f64) {
    println("[{x:6.2}]")
}
fn optional(early: bool) {
    if early {
        println(1.25f32)
    }
    println("{2.5f32:.1}")
}
@export
pub fn main() {
    layout(1.5f64)
    layout(f64.from_bits(0x7ff8000000000000u64))
    optional(false)
    optional(true)
}
"#;
    let expected = "[  1.50]\n[   NaN]\n2.5\n1.25\n2.5\n";
    let native = compile_checked("r11_branch64", src, PointerWidth::W64);
    assert_eq!(run_main_stdout(&native, PointerWidth::W64), expected);
    let wasm = compile_checked("r11_branch32", src, PointerWidth::W32);
    assert_eq!(run_wasm_stdout(&wasm), expected);
}

#[test]
fn r11_owned_strings_use_shortest_unless_precision_is_explicit() {
    let src = r#"
@export
pub fn main() {
    let wide = 1.5f64
    let narrow = 2.5f32
    println(wide.to_string().as_str())
    println(narrow.to_string().as_str())
    println("{wide:.2}")
    println("{narrow:.2}")
}
"#;
    // 3/2 and 5/2 are exact in both bases. Each needs just one fractional digit.
    let expected = "1.5\n2.5\n1.50\n2.50\n";
    let native = compile_checked("r11_owned64", src, PointerWidth::W64);
    assert_eq!(run_main_stdout(&native, PointerWidth::W64), expected);
    let wasm = compile_checked("r11_owned32", src, PointerWidth::W32);
    assert_eq!(run_wasm_stdout(&wasm), expected);
}

#[test]
fn r11_fmt_into_writes_the_callers_array() {
    let src = r#"
@no_alloc
fn format(mut out: [u8; 8], x: f64) -> u32 {
    match fmt_into(mut out, "{x}") {
        Ok(s) => s.len().to_u32(),
        Err(_) => 0u32,
    }
}
@export
pub fn main() {
    let mut out = [42u8; 8]
    println(format(mut out, 1.5f64))
    println(out[0usize])
    println(out[1usize])
    println(out[2usize])
    println(out[3usize])
}
"#;
    let expected = "3\n49\n46\n53\n42\n";
    let native = compile_checked("r11_buffer64", src, PointerWidth::W64);
    assert_eq!(run_main_stdout(&native, PointerWidth::W64), expected);
    let wasm = compile_checked("r11_buffer32", src, PointerWidth::W32);
    assert_eq!(run_wasm_stdout(&wasm), expected);
}

#[test]
fn r11_nonfinite_layout_does_not_pad_with_digits() {
    let src = r#"
@export
pub fn main() {
    let inf = f32.from_bits(0x7f800000u32)
    let neg = f64.from_bits(0xfff0000000000000u64)
    let nan = f64.from_bits(0xfff8000000000000u64)
    println("[{inf:06}][{neg:06.2}][{nan:06}]")
}
"#;
    let expected = "[   Inf][  -Inf][   NaN]\n";
    let native = compile_checked("r11_padding64", src, PointerWidth::W64);
    assert_eq!(run_main_stdout(&native, PointerWidth::W64), expected);
    let wasm = compile_checked("r11_padding32", src, PointerWidth::W32);
    assert_eq!(run_wasm_stdout(&wasm), expected);
}

#[test]
fn r11_user_functions_cannot_shadow_the_formatter() {
    let src = r#"
fn __slime_float_fmt_f64() -> u32 { 7u32 }
fn __slime_float_fmt_cmp() -> u32 { 11u32 }
@export
pub fn main() {
    println(__slime_float_fmt_f64())
    println(1.5f64)
    println(__slime_float_fmt_cmp())
    println(2.5f32)
}
"#;
    let expected = "7\n1.5\n11\n2.5\n";
    let native = compile_checked("r11_names64", src, PointerWidth::W64);
    assert_eq!(run_main_stdout(&native, PointerWidth::W64), expected);
    let wasm = compile_checked("r11_names32", src, PointerWidth::W32);
    assert_eq!(run_wasm_stdout(&wasm), expected);
}

#[test]
fn r11_contract_output_matches_on_all_printing_backends() {
    let f64_bits = bit_list_f64();
    let f32_bits = bit_list_f32();
    let mut src = String::from(
        "fn show64(x: f64) {\n    println(x)\n    println(\"{x}\")\n}\nfn show32(x: f32) {\n    println(x)\n    println(\"{x}\")\n}\n@export\npub fn main() {\n",
    );
    src.push_str(&format!("    let f64_bits: [u64; {}] = [", f64_bits.len()));
    for (i, bits) in f64_bits.iter().enumerate() {
        if i > 0 {
            src.push_str(", ");
        }
        src.push_str(&format!("0x{bits:016x}u64"));
    }
    src.push_str("]\n    let mut i = 0usize\n    while i < f64_bits.len() {\n        show64(f64.from_bits(f64_bits[i]))\n        i += 1usize\n    }\n");
    src.push_str(&format!("    let f32_bits: [u32; {}] = [", f32_bits.len()));
    for (i, bits) in f32_bits.iter().enumerate() {
        if i > 0 {
            src.push_str(", ");
        }
        src.push_str(&format!("0x{bits:08x}u32"));
    }
    src.push_str("]\n    let mut j = 0usize\n    while j < f32_bits.len() {\n        show32(f32.from_bits(f32_bits[j]))\n        j += 1usize\n    }\n");
    let precision_cases = [
        (78.125f64, 2u32),
        (0.375, 2),
        (2.5, 0),
        (3.5, 0),
        (1.25, 1),
        (-1.25, 1),
        (0.005, 2),
        (2.675, 2),
        (1e20, 1),
        (-0.0, 2),
        (1e-7, 4),
        (5e-324, 2),
        (1.0e308, 12),
        (f64::INFINITY, 2),
        (f64::NEG_INFINITY, 2),
        (f64::NAN, 2),
        (f64::MAX, 0),
        (f64::MAX, 12),
        (5e-324, 12),
        (-5e-324, 12),
    ];
    for (value, prec) in precision_cases {
        src.push_str(&format!(
            "    let x = f64.from_bits(0x{:016x}u64)\n    println(\"{{x:.{prec}}}\")\n",
            value.to_bits()
        ));
    }
    for (value, prec) in [
        (78.125f32, 2u32),
        (0.375, 2),
        (2.5, 0),
        (-1.25, 1),
        (1e-7, 4),
        (f32::NAN, 2),
        (f32::MAX, 12),
        (f32::MIN_POSITIVE, 12),
    ] {
        src.push_str(&format!(
            "    let x = f32.from_bits(0x{:08x}u32)\n    println(\"{{x:.{prec}}}\")\n",
            value.to_bits()
        ));
    }
    for prec in 0..=12u32 {
        for value in [78.125f64, -0.375] {
            src.push_str(&format!(
                "    let x = f64.from_bits(0x{:016x}u64)\n    println(\"{{x:.{prec}}}\")\n",
                value.to_bits()
            ));
        }
        let value = 0.375f32;
        src.push_str(&format!(
            "    let x = f32.from_bits(0x{:08x}u32)\n    println(\"{{x:.{prec}}}\")\n",
            value.to_bits()
        ));
    }
    src.push_str(
        "    println(0.1f64 + 0.2f64)\n\
         \x20   println(\"{0.1f64 + 0.2f64}\")\n\
         \x20   println(-0.0f64)\n\
         \x20   let nan_expr = 0.0f64 / 0.0f64\n\
         \x20   println(nan_expr)\n\
         \x20   println(\"{nan_expr:.2}\")\n",
    );
    src.push_str(
        "    let lay = 3.14159f64\n\
         \x20   let neg = -1.25f64\n\
         \x20   let z = -0.0f64\n\
         \x20   let n = -42i32\n\
         \x20   let m = -1i32\n\
         \x20   let min = -2147483648i32\n\
         \x20   let big = -1i64\n\
         \x20   let b8 = -1i8\n\
         \x20   let b16 = -2i16\n\
         \x20   println(\"[{b8:x}][{b8:04x}][{b16:x}]\")\n\
         \x20   println(\"[{lay:>8.2}][{lay:<10.2}][{lay:^10.2}][{lay:08.2}][{lay:+08.2}]\")\n\
         \x20   println(\"[{neg:>8.1}][{neg:08.2}][{neg:+8.1}][{z:>6.1}][{z:+08.2}]\")\n\
         \x20   println(\"[{n:05}][{n:+05}][{n:>6}][{n:<6}][{n:^6}][{min:x}][{min:X}][{m:b}][{m:x}][{m:010x}]\")\n\
         \x20   println(\"[{big:x}][{big:X}][{big:b}][{n:x}][{n:08x}][{n:X}]\")\n",
    );
    src.push_str("}\n");

    let expected = {
        let mut out = String::new();
        for &bits in &f64_bits {
            let s = shortest_ref_f64(f64::from_bits(bits));
            out.push_str(&s);
            out.push('\n');
            out.push_str(&s);
            out.push('\n');
        }
        for &bits in &f32_bits {
            let s = shortest_ref_f32(f32::from_bits(bits));
            out.push_str(&s);
            out.push('\n');
            out.push_str(&s);
            out.push('\n');
        }
        for (value, prec) in precision_cases {
            out.push_str(&fixed_ref_f64(value, prec));
            out.push('\n');
        }
        for (value, prec) in [
            (78.125f32, 2u32),
            (0.375, 2),
            (2.5, 0),
            (-1.25, 1),
            (1e-7, 4),
            (f32::NAN, 2),
            (f32::MAX, 12),
            (f32::MIN_POSITIVE, 12),
        ] {
            out.push_str(&fixed_ref_f32(value, prec));
            out.push('\n');
        }
        for prec in 0..=12u32 {
            for value in [78.125f64, -0.375] {
                out.push_str(&fixed_ref_f64(value, prec));
                out.push('\n');
            }
            out.push_str(&fixed_ref_f32(0.375f32, prec));
            out.push('\n');
        }
        out.push_str("0.30000000000000004\n0.30000000000000004\n-0\nNaN\nNaN\n");
        out.push_str("[ff][00ff][fffe]\n");
        out.push_str("[    3.14][3.14      ][   3.14   ][00003.14][+0003.14]\n");
        out.push_str("[    -1.2][-0001.25][    -1.2][  -0.0][-0000.00]\n");
        out.push_str(&format!("[-0042][-0042][   -42][-42   ][ -42  ][80000000][80000000][{}][ffffffff][00ffffffff]\n", "1".repeat(32)));
        out.push_str(&format!(
            "[{}][{}][{}][ffffffd6][ffffffd6][FFFFFFD6]\n",
            "f".repeat(16),
            "F".repeat(16),
            "1".repeat(64)
        ));
        out
    };

    let mir64 = compile_checked("r11_contract64", &src, PointerWidth::W64);
    let got = run_main_stdout(&mir64, PointerWidth::W64);
    assert_eq!(got, expected, "contract output mismatch");

    let mir32 = compile_checked("r11_contract32", &src, PointerWidth::W32);
    let mut vm32 = vm_for(&mir32);
    vm32.call_by_name("main", vec![]).expect("vm32 main");
    assert_eq!(vm32.take_stdout(), expected, "wasm32 VM target mismatch");
    let wasm = run_wasm_stdout(&mir32);
    assert_eq!(wasm, expected, "wasm32 output mismatch");
}

fn hash_program(start: u64, short_count: u64) -> String {
    let offset = start.wrapping_mul(SPLITMIX_STEP);
    let f64_seed = 0x0123_4567_89ab_cdefu64.wrapping_add(offset);
    let f32_seed = 0xdead_beef_cafe_1234u64.wrapping_add(offset);
    let expected_short64 = ref_hash_short_f64(f64_seed, short_count);
    let expected_short32 = ref_hash_short_f32(f32_seed, short_count);
    let splitmix = "        state = state.wrapping_add(0x9e3779b97f4a7c15u64)\n        let mut z = state\n        z = (z ^ (z >> 30u32)).wrapping_mul(0xbf58476d1ce4e5b9u64)\n        z = (z ^ (z >> 27u32)).wrapping_mul(0x94d049bb133111ebu64)\n        z = z ^ (z >> 31u32)\n";
    format!(
        r#"@no_alloc
fn hash_str(h: u64, s: str) -> u64 {{
    let bs = s.as_bytes()
    let mut i = 0usize
    let mut hh = h
    while i < bs.len() {{
        hh = (hh ^ bs[i].to_u64()).wrapping_mul(1099511628211u64)
        i += 1usize
    }}
    hh
}}

@no_alloc
fn mix(h: u64) -> u64 {{
    (h ^ 10u64).wrapping_mul(1099511628211u64)
}}

@no_alloc
fn hash_one_short64(h: u64, x: f64) -> u64 {{
    let mut buf = [0u8; 336]
    match fmt_into(mut buf, "{{x}}") {{ Ok(s) => mix(hash_str(h, s)), Err(_) => 0u64 }}
}}

@no_alloc
fn hash_one_short32(h: u64, x: f32) -> u64 {{
    let mut buf = [0u8; 336]
    match fmt_into(mut buf, "{{x}}") {{ Ok(s) => mix(hash_str(h, s)), Err(_) => 0u64 }}
}}

@no_alloc
fn hash_short_f64(seed: u64, count: u64) -> u64 {{
    let mut state = seed
    let mut h = 14695981039346656037u64
    let mut k = 0u64
    while k < count {{
{splitmix}        h = hash_one_short64(h, f64.from_bits(z))
        k += 1u64
    }}
    h
}}

@no_alloc
fn hash_short_f32(seed: u64, count: u64) -> u64 {{
    let mut state = seed
    let mut h = 14695981039346656037u64
    let mut k = 0u64
    while k < count {{
{splitmix}        let b = (z & 4294967295u64).to_u32()
        h = hash_one_short32(h, f32.from_bits(b))
        k += 1u64
    }}
    h
}}

@export
pub fn r11_check() -> i32 {{
    if hash_short_f64(0x{f64_seed:016x}u64, {short_count}u64) != 0x{expected_short64:016x}u64 {{ return 1 }}
    if hash_short_f32(0x{f32_seed:016x}u64, {short_count}u64) != 0x{expected_short32:016x}u64 {{ return 2 }}
    0i32
}}
"#
    )
}

fn run_hash_vm(src: &str) -> Result<(), String> {
    let mir64 = compile_checked("r11_hash_vm", src, PointerWidth::W64);
    let mut vm = vm_for(&mir64);
    let res = vm
        .call_by_name("r11_check", vec![])
        .map_err(|e| format!("vm error: {e:?}"))?;
    if res != Value::I32(0) {
        return Err(format!("vm returned {res:?}"));
    }
    Ok(())
}

fn run_hash_other_backends(src: &str) -> Result<(), String> {
    let mir64 = compile_checked("r11_hash64", src, PointerWidth::W64);
    let mut jit = LiveSession::new(
        mir64.clone(),
        JitOptions {
            opt_level: "none",
            ..JitOptions::default()
        },
    )
    .map_err(|e| format!("jit: {e:?}"))?;
    let jit_res = jit
        .call_by_name("r11_check", vec![])
        .map_err(|e| format!("jit error: {e:?}"))?;
    if jit_res != Value::I32(0) {
        return Err(format!("jit returned {jit_res:?}"));
    }

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&mir64, &opts).map_err(|e| format!("emit native: {e:?}"))?;
    let dir = unique_tmp("hash_native");
    let bin = dir.join("hash");
    let harness = "extern int r11_check(void);\nint main(void) { return r11_check(); }\n";
    if let Err(e) = compile_native(&ir.llvm_ir, &bin, &opts, Some(harness)) {
        let _ = fs::remove_dir_all(&dir);
        return Err(format!("compile native: {e:?}"));
    }
    let out = Command::new(&bin)
        .output()
        .map_err(|e| format!("run native: {e}"))?;
    let _ = fs::remove_dir_all(&dir);
    if !out.status.success() {
        return Err(format!("native failed status={:?}", out.status));
    }

    let mir32 = compile_checked("r11_hash32", src, PointerWidth::W32);
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["r11_check".to_owned()],
        ..CodegenOptions::default()
    };
    let w_ir = emit_module(&mir32, &w_opts).map_err(|e| format!("emit wasm: {e:?}"))?;
    let dir = unique_tmp("hash_wasm");
    let wasm = dir.join("hash.wasm");
    compile_wasm(&w_ir.llvm_ir, &wasm, &w_opts).map_err(|e| format!("compile wasm: {e:?}"))?;
    let mjs = format!(
        "import fs from 'node:fs';\nconst bytes = fs.readFileSync({:?});\nconst {{ instance }} = await WebAssembly.instantiate(bytes, {{ env: {{ __slime_trap(code) {{ throw new Error('trap:' + code); }} }} }});\nconst r = instance.exports.r11_check();\nif (r !== 0) {{ console.error('wasm returned', r); process.exit(1); }}\n",
        wasm.to_string_lossy()
    );
    let mjs_path = dir.join("check.mjs");
    fs::write(&mjs_path, mjs).expect("write mjs");
    let out = Command::new("node")
        .arg(&mjs_path)
        .output()
        .map_err(|e| format!("node: {e}"))?;
    let _ = fs::remove_dir_all(&dir);
    if !out.status.success() {
        return Err(format!(
            "wasm failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

#[test]
fn r11_seeded_patterns_match_independent_formatter_on_every_backend() {
    // Seeded SplitMix64 bit patterns per width, compared with an independent
    // formatter. The VM interpreter runs the same MIR formatter more slowly;
    // a larger campaign is available with SLIME_R11_PATTERNS and SLIME_R11_VM_PATTERNS.
    let fast_count: u64 = std::env::var("SLIME_R11_PATTERNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000);
    let vm_count: u64 = std::env::var("SLIME_R11_VM_PATTERNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(16);
    assert!(fast_count > 0 && vm_count > 0);
    // A fresh VM per chunk keeps the campaign within the VM step budget.
    // Jump directly to each chunk's SplitMix state to cover one contiguous stream.
    const CHUNK: u64 = 4096;
    let workers = std::env::var("SLIME_R11_VM_WORKERS")
        .map_or(1, |s| s.parse::<u64>().expect("VM worker count"))
        .min(vm_count.div_ceil(CHUNK));
    assert!(workers > 0);
    std::thread::scope(|scope| {
        for worker in 0..workers {
            scope.spawn(move || {
                let stride = usize::try_from(workers * CHUNK).expect("VM chunk stride");
                for start in (worker * CHUNK..vm_count).step_by(stride) {
                    let count = (vm_count - start).min(CHUNK);
                    let vm_src = hash_program(start, count);
                    if let Err(e) = run_hash_vm(&vm_src) {
                        panic!("vm seeded patterns start={start} count={count}: {e}");
                    }
                    eprintln!("vm passed both widths start={start} count={count}");
                }
            });
        }
    });
    let fast_src = hash_program(0, fast_count);
    if let Err(e) = run_hash_other_backends(&fast_src) {
        panic!("jit/native/wasm seeded patterns: {e}");
    }
    eprintln!("jit/native/wasm passed both widths count={fast_count}");
}

#[test]
fn r11_adjacent_notation_boundaries_and_twelve_digit_ties() {
    // Python repr and Decimal(repr(x)) give the two adjacent spellings.
    // 1/8192 is an exact half at digit 13. The retained digits are even
    // for one unit and odd for three. Also check the sign of rounded zero.
    let src = r#"
fn show(a: f64, b: f64, v: i32) {
    println("{a} {b}")
    println(a)
    println(b)
    println("{v:012X}")
}
fn rounded(x: f64) {
    println("{x:020.12} {x:+.0}")
}
@export
pub fn main() {
    show(9.999999999999997e-7f64, 9.999999999999999e20f64, -2147483647i32)
    rounded(1.0f64 / 8192.0f64)
    rounded(-3.0f64 / 8192.0f64)
    rounded(-0.5f64)
    rounded(2.5f64)
    rounded(3.5f64)
}
"#;
    let expected = "9.999999999999997e-7 999999999999999900000
9.999999999999997e-7
999999999999999900000
000080000001
0000000.000122070312 +0
-000000.000366210938 -0
-000000.500000000000 -0
0000002.500000000000 +2
0000003.500000000000 +4
";
    let host = compile_checked("r11_boundary64", src, PointerWidth::W64);
    assert_eq!(run_main_stdout(&host, PointerWidth::W64), expected);
    let web = compile_checked("r11_boundary32", src, PointerWidth::W32);
    assert_eq!(run_wasm_stdout(&web), expected);
}
