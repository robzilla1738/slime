//! Ticket T07 4-backend differential parity, provenance traps, ABI size checks,
//! `#113` returned `mut @copy` mutation, and negative view-struct / Owned<V> diagnostics.

use std::process::Command;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{layout::type_size_align_abi, JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_mir::TrapCode;
use slime_syntax::parse;
use slime_vm::{Value, Vm, VmError};

const T07_PARITY_SRC: &str = r#"
view struct Token {
    kind: i32,
    text: str,
}

view struct Pair {
    first: str,
    second: str,
}

view struct TokenDoc {
    header: str,
    tokens: Vec<Token>,
    hdr_span: StrSpan,
}

view struct ByteWrap {
    data: [u8],
}

fn parse_from_view_str(s: view String) -> Owned<Pair> {
    Owned.parse(s, |src| split_pair(src))
}

fn parse_from_view_bytes(bs: view Vec<u8>) -> Owned<ByteWrap> {
    Owned.parse(bs, |src| ByteWrap { data: src })
}

@copy
struct Item {
    stock: u32,
}

struct Shop {
    item: Item,
}

impl Shop {
    fn item_mut(mut self) -> mut Item {
        self.item
    }
}

fn split_pair(src: str) -> Pair {
    let n = src.len()
    let mut sep = 0usize
    while sep < n {
        if src[sep] == 58u8 {
            return Pair { first: src[0usize..sep], second: src[(sep + 1usize)..n] }
        }
        sep += 1usize
    }
    Pair { first: src, second: "" }
}

fn lex_into(src: str, mut out: Vec<Token> from src) {
    let n = src.len()
    let mut i = 0usize
    let mut start = 0usize
    while i < n {
        if src[i] == 32u8 {
            if i > start {
                out.push(Token { kind: 1, text: src[start..i] })
            }
            start = i + 1usize
        }
        i += 1usize
    }
    if n > start {
        out.push(Token { kind: 2, text: src[start..n] })
    }
}

fn parse_pair_owned(take raw: String) -> Owned<Pair> {
    Owned.parse(raw, |src| split_pair(src))
}

fn parse_doc_owned(take raw: String) -> Result<Owned<TokenDoc>, i32> {
    Owned.parse(raw, |src| {
        if src.len() == 0usize {
            return Err(7)
        }
        let p = split_pair(src)
        let mut toks: Vec<Token> from src = Vec.new()
        lex_into(p.second, mut toks)
        let hdr_span = src.span_of(p.first)
        Ok(TokenDoc { header: p.first, tokens: toks, hdr_span: hdr_span })
    })
}

fn read_doc_score(doc: view Owned<TokenDoc>) -> i32 {
    let v = doc.view()
    let raw = doc.raw_str()
    let re_hdr = raw.slice(v.hdr_span)
    let hdr_sp = raw.span_of(v.header)
    let mut acc = v.header.len().to_i32() + re_hdr.len().to_i32() + hdr_sp.len.to_i32() + hdr_sp.start.to_i32()
    let mut i = 0usize
    while i < v.tokens.len() {
        acc += v.tokens[i].kind * 10 + v.tokens[i].text.len().to_i32()
        i += 1usize
    }
    acc
}

pub fn check_view_structs_and_spans() -> i32 {
    let s = String.from("alpha beta gamma")
    let mut toks: Vec<Token> from s = Vec.new()
    lex_into(s.as_str(), mut toks)
    let sp0 = s.span_of(toks[1usize].text)
    let sp64 = s.span64_of(toks[2usize].text)
    let sub0 = s.slice(sp0)
    let sub64 = s.slice(sp64)
    let lit_sp = StrSpan.new(1u32, 3u32)
    let lit_sub = "hello".slice(lit_sp)
    let sp64_man = StrSpan64.new(2u64, 2u64)
    let sub64_man = "abcdef".slice(sp64_man)

    let mut bytes: Vec<u8> = Vec.new()
    bytes.push(10u8)
    bytes.push(20u8)
    bytes.push(30u8)
    bytes.push(40u8)
    let bsub = bytes[1usize..3usize]
    let bsp = bytes.span_of(bsub)
    let bback = bytes.slice(bsp)
    let bsp_man = ByteSpan.new(0u32, 2u32)
    let bback_man = bytes.slice(bsp_man)
    let b_ok = bsp.start.to_i32() * 10 + bsp.len.to_i32() + bback[0usize].to_i32() + bback_man[1usize].to_i32()

    let raw_bytes_len = s.as_str().as_bytes().len().to_i32()
    // toks: (10+5) + (10+4) + (20+5) = 54
    // sp0: 6+4=10, sp64: 11+5=16, sub0: 4, sub64: 5, lit_sub: 3, sub64_man: 2
    // b_ok: 10+2+20+20 = 52, raw_bytes_len: 16
    let mut tsum = 0
    let mut i = 0usize
    while i < toks.len() {
        tsum += toks[i].kind * 10 + toks[i].text.len().to_i32()
        i += 1usize
    }
    tsum + sp0.start.to_i32() + sp0.len.to_i32() + sp64.start.to_i32() + sp64.len.to_i32() +
        sub0.len().to_i32() + sub64.len().to_i32() + lit_sub.len().to_i32() + sub64_man.len().to_i32() +
        b_ok + raw_bytes_len
}

pub fn check_owned_moves_and_maps() -> i32 {
    let p_owned = parse_pair_owned(String.from("host:example.com"))
    let p_score = p_owned.view().first.len().to_i32() * 10 + p_owned.view().second.len().to_i32()
    let p_raw_sp = p_owned.raw_str().span_of(p_owned.view().second)
    let p_raw_check = p_raw_sp.start.to_i32() + p_raw_sp.len.to_i32()

    let mut store: Map<String, Owned<TokenDoc>> = Map.new()
    match parse_doc_owned(String.from("req:one two three")) {
        Ok(d) => store.insert(String.from("a"), d),
        Err(_) => return -1,
    }
    match parse_doc_owned(String.from("")) {
        Ok(_) => return -2,
        Err(code) => {
            if code != 7 {
                return -3
            }
        }
    }
    let mut list: Vec<Owned<TokenDoc>> = Vec.new()
    match parse_doc_owned(String.from("hdr:x yy")) {
        Ok(d) => list.push(d),
        Err(_) => return -4,
    }

    let map_score = match store.get("a") {
        Some(doc) => read_doc_score(doc),
        None => -10,
    }
    let vec_score = match list.get(0usize) {
        Some(doc) => read_doc_score(doc),
        None => -20,
    }

    // Owned.parse on `view String` and `view Vec<u8>` copies cleanly into Owned<V>.
    let mut sm: Map<String, String> = Map.new()
    sm.insert(String.from("k"), String.from("ab:cdef"))
    let view_s_score = match sm.get("k") {
        Some(vs) => {
            let ov = parse_from_view_str(vs)
            ov.view().first.len().to_i32() * 10 + ov.view().second.len().to_i32()
        }
        None => -30,
    }
    let mut bm: Map<i32, Vec<u8>> = Map.new()
    let mut bv: Vec<u8> = Vec.new()
    bv.push(1u8)
    bv.push(2u8)
    bv.push(3u8)
    bm.insert(1, bv)
    let view_b_score = match bm.get(1) {
        Some(vb) => {
            let ob = parse_from_view_bytes(vb)
            ob.view().data.len().to_i32() + ob.raw().span_of(ob.view().data).len.to_i32()
        }
        None => -40,
    }

    // #113: direct mutation through a call returning `mut @copy T`.
    let mut shop = Shop { item: Item { stock: 5u32 } }
    shop.item_mut().stock += 2u32
    let stock_val = shop.item.stock.to_i32()

    // p_score = 4*10 + 11 = 51, p_raw_check = 5 + 11 = 16
    // map_score ("req:one two three"): hdr=3+3+3+0=9, toks=(13)+(13)+(25)=51 => 60
    // vec_score ("hdr:x yy"): hdr=3+3+3+0=9, toks=(11)+(22)=33 => 42
    // view_s_score = 2*10 + 4 = 24, view_b_score = 3 + 3 = 6, stock_val = 7
    p_score + p_raw_check + map_score + vec_score + view_s_score + view_b_score + stock_val
}

pub fn run_all() -> i32 {
    check_view_structs_and_spans() + check_owned_moves_and_maps()
}

pub fn abi_sizes_probe(a: StrSpan, b: ByteSpan, c: StrSpan64) -> i32 {
    a.len.to_i32() + b.len.to_i32() + c.len.to_i32()
}

pub fn trap_span_provenance_diff_alloc() -> i32 {
    let a = String.from("hello")
    let b = String.from("hello")
    let sp = a.span_of(b[0usize..2usize])
    sp.len.to_i32()
}

pub fn trap_span_slice_oob() -> i32 {
    let s = String.from("abc")
    s.slice(StrSpan.new(2u32, 5u32)).len().to_i32()
}

pub fn trap_span_slice_utf8_mid() -> i32 {
    let s = String.from("é")
    s.slice(StrSpan.new(0u32, 1u32)).len().to_i32()
}

pub fn trap_span_foreign_owned() -> i32 {
    let other = String.from("host:example.com")
    let owned = parse_pair_owned(String.from("host:example.com"))
    let sp = other.span_of(owned.view().second)
    sp.len.to_i32()
}
"#;

fn check_error_codes(src: &str) -> Vec<String> {
    let parsed = parse(FileId(0), src);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let check = check_module_for_target(&hir, PointerWidth::W64);
    parsed
        .diagnostics
        .as_slice()
        .iter()
        .chain(hir.diagnostics.as_slice().iter())
        .chain(check.diagnostics.as_slice().iter())
        .filter_map(|d| d.code.as_ref().map(|c| c.as_str().to_owned()))
        .collect()
}

fn compile_for_width(src: &str, width: PointerWidth) -> slime_mir::Module {
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    let check = check_module_for_target(&hir, width);
    assert!(!check.diagnostics.has_errors(), "check: {:?}", check.diagnostics);
    let mut mir = lower_to_mir_with_profile("t07_parity", &hir, &check, BuildProfile::Dev)
        .unwrap_or_else(|d| panic!("lower: {d:?}"));
    verify_mir(&mut mir).unwrap_or_else(|d| panic!("mir: {d:?}"));
    mir
}

#[test]
fn t07_four_backend_parity_and_asan_ubsan() {
    let mir64 = compile_for_width(T07_PARITY_SRC, PointerWidth::W64);
    let mir32 = compile_for_width(T07_PARITY_SRC, PointerWidth::W32);

    // Verify exact ABI sizes of StrSpan (8B), ByteSpan (8B), StrSpan64 (16B).
    let probe = mir64
        .functions
        .iter()
        .find(|f| f.name == "abi_sizes_probe")
        .expect("abi_sizes_probe");
    assert_eq!(type_size_align_abi(&mir64, &probe.locals[0].ty), Some((8, 4)), "StrSpan size/align");
    assert_eq!(type_size_align_abi(&mir64, &probe.locals[1].ty), Some((8, 4)), "ByteSpan size/align");
    assert_eq!(type_size_align_abi(&mir64, &probe.locals[2].ty), Some((16, 8)), "StrSpan64 size/align");

    // 1. VM
    let mut vm = Vm::new(&mir64);
    let Value::I32(expected_spans) = vm
        .call_by_name("check_view_structs_and_spans", vec![])
        .expect("vm spans")
    else {
        panic!("expected i32");
    };
    let Value::I32(expected_owned) = vm
        .call_by_name("check_owned_moves_and_maps", vec![])
        .expect("vm owned")
    else {
        panic!("expected i32");
    };
    let Value::I32(expected_all) = vm.call_by_name("run_all", vec![]).expect("vm all") else {
        panic!("expected i32");
    };
    assert_eq!(expected_spans, 162, "view structs & spans checksum");
    assert_eq!(expected_owned, 206, "owned moves/maps/views/#113 checksum");
    assert_eq!(expected_all, 368);

    let traps = [
        "trap_span_provenance_diff_alloc",
        "trap_span_slice_oob",
        "trap_span_slice_utf8_mid",
        "trap_span_foreign_owned",
    ];
    for trap_fn in traps {
        let err = vm.call_by_name(trap_fn, vec![]).expect_err(trap_fn);
        assert!(
            matches!(err, VmError::Trap { code: TrapCode::OutOfBounds, .. }),
            "expected OutOfBounds for vm {trap_fn}, got {err:?}"
        );
    }

    // 2. Cranelift JIT (`--jit-verify`)
    let mut session = LiveSession::new(
        mir64.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("cranelift compile");
    assert_eq!(session.call_by_name("run_all", vec![]).expect("jit all"), Value::I32(expected_all));
    for trap_fn in traps {
        let err = session.call_by_name(trap_fn, vec![]).expect_err(trap_fn);
        assert!(
            err.to_string().contains("OutOfBounds") || format!("{err:?}").contains("OutOfBounds"),
            "expected OutOfBounds for jit {trap_fn}, got {err:?}"
        );
    }

    // 3. Native LLVM (-O0 + ASan/UBSan and -O3)
    let harness = format!(
        r#"
        #include <stdint.h>
        #include <stdio.h>
        extern int32_t run_all(void);
        int main(void) {{
            int32_t a = run_all();
            if (a != {expected_all}) {{ fprintf(stderr, "all: %d != %d\n", a, {expected_all}); return 1; }}
            return 0;
        }}
        "#
    );
    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            ..Default::default()
        };
        let ir = emit_module(&mir64, &opts).expect("emit native LLVM");
        if opt == OptLevel::O0 {
            let san_dir = std::env::temp_dir().join(format!("slime_t07_asan_{}", std::process::id()));
            std::fs::create_dir_all(&san_dir).expect("mkdir asan");
            let ll = san_dir.join("mod.ll");
            let main_c = san_dir.join("main.c");
            let san_bin = san_dir.join("bin");
            std::fs::write(&ll, &ir.llvm_ir).expect("write ll");
            let san_harness = format!(
                "#include <stdio.h>\n#include <stdint.h>\n#include <stdlib.h>\nvoid __slime_trap(uint32_t code) {{ fprintf(stderr, \"TRAP code=%u\\n\", code); exit(100 + (int)code); }}\n{harness}"
            );
            std::fs::write(&main_c, san_harness).expect("write main.c");
            let mut build = Command::new("clang");
            // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
            // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
            // uninstrumented on Windows so the parity assertions still execute.
            build.args(["-O1", "-g", "-Wno-override-module"]);
            #[cfg(not(target_os = "windows"))]
            build.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
            let build = build
                .arg(&ll)
                .arg(&main_c)
                .args(["-o"])
                .arg(&san_bin)
                .output()
                .expect("clang asan");
            assert!(
                build.status.success(),
                "clang ASan build failed:\n{}",
                String::from_utf8_lossy(&build.stderr)
            );
            let asan_opts = if cfg!(target_os = "linux") {
                "detect_leaks=1:halt_on_error=1"
            } else {
                "halt_on_error=1"
            };
            let san_run = Command::new(&san_bin)
                .env("ASAN_OPTIONS", asan_opts)
                .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
                .output()
                .expect("run asan");
            let _ = std::fs::remove_dir_all(&san_dir);
            assert!(
                san_run.status.success(),
                "ASan/UBSan failed: status={:?} stderr={}",
                san_run.status,
                String::from_utf8_lossy(&san_run.stderr)
            );
        }
        let out_path = std::env::temp_dir().join(format!("slime_t07_native_{}_{opt:?}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_path, &opts, Some(&harness)).expect("compile native LLVM");
        let run = Command::new(&bin.path).output().expect("run native");
        let _ = std::fs::remove_file(&bin.path);
        assert!(
            run.status.success(),
            "native {opt:?} failed: status={:?} stderr={}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        );
    }

    // 4. Freestanding wasm32 executed via Node.js
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let w_ir = emit_module(&mir32, &w_opts).expect("emit wasm LLVM");
    let w_dir = std::env::temp_dir().join(format!("slime_t07_wasm_{}", std::process::id()));
    std::fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let w_path = w_dir.join("t07.wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_path, &w_opts).expect("compile wasm");
    let mjs = format!(
        r#"
        import fs from 'node:fs';
        const bytes = fs.readFileSync({:?});
        const {{ instance }} = await WebAssembly.instantiate(bytes, {{
            env: {{
                __slime_trap(code) {{ throw new Error('trap:' + code); }},
            }}
        }});
        const all = instance.exports.run_all();
        if (all !== {expected_all}) {{
            console.error('mismatch', all, '!=', {expected_all});
            process.exit(1);
        }}
        for (const fn of ['trap_span_provenance_diff_alloc', 'trap_span_slice_oob', 'trap_span_slice_utf8_mid', 'trap_span_foreign_owned']) {{
            let trapped = false;
            try {{ instance.exports[fn](); }} catch (e) {{ trapped = true; }}
            if (!trapped) {{ console.error('no trap for', fn); process.exit(2); }}
        }}
        "#,
        wasm.path.to_string_lossy()
    );
    let mjs_path = w_dir.join("check.mjs");
    std::fs::write(&mjs_path, mjs).expect("write mjs");
    let node = Command::new("node").arg(&mjs_path).output().expect("node");
    let _ = std::fs::remove_dir_all(&w_dir);
    assert!(
        node.status.success(),
        "wasm32 run failed: status={:?} stderr={}",
        node.status,
        String::from_utf8_lossy(&node.stderr)
    );
}

#[test]
fn t07_negative_view_struct_and_owned_diagnostics() {
    let cases = [
        ("plain struct with str", "struct Bad { text: str }", "E0401"),
        ("plain struct with slice", "struct Bad { data: [u8] }", "E0401"),
        (
            "plain struct nesting view struct",
            "view struct Tok { text: str }\nstruct Bad { tok: Tok }",
            "E0401",
        ),
        ("@copy struct with str", "@copy struct Bad { s: str }", "E0401"),
        (
            "view struct escaping local src",
            r#"
view struct Tok { kind: i32, text: str }
fn f() -> Tok {
    let s = String.from("hi")
    Tok { kind: 1, text: s[0usize..1usize] }
}
"#,
            "E0409",
        ),
        (
            "mutate src while Vec<Token> from src is live",
            r#"
view struct Tok { kind: i32, text: str }
fn f() {
    let mut s = String.from("hi")
    let mut out: Vec<Tok> from s = Vec.new()
    out.push(Tok { kind: 1, text: s[0usize..1usize] })
    s.push_str("!")
    let _ = out.len()
}
"#,
            "E0404",
        ),
        (
            "push wrong source into Vec<Token> from a",
            r#"
view struct Tok { kind: i32, text: str }
fn f(a: str, b: str, mut out: Vec<Tok> from a) {
    out.push(Tok { kind: 1, text: b })
}
"#,
            "E0409",
        ),
        (
            "Owned.parse capturing external str",
            r#"
view struct Pair { a: str, b: str }
fn f(take raw: String, ext: str) -> Owned<Pair> {
    Owned.parse(raw, |src| Pair { a: src, b: ext })
}
"#,
            "E0409",
        ),
        (
            "Owned.parse wrapping mut view",
            r#"
view struct BadMut { r: mut i32 }
fn f(take raw: String) -> Owned<BadMut> {
    Owned.parse(raw, |src| BadMut { r: 1 })
}
"#,
            "E0405",
        ),
        (
            "view struct with mut field rejected in slime check",
            "view struct BadMut { r: mut i32 }",
            "E0405",
        ),
        (
            "Owned.parse Result error containing borrowed view",
            r#"
fn f(take raw: String) -> Result<Owned<str>, str> {
    Owned.parse(raw, |src| Err(src))
}
"#,
            "E0409",
        ),
        (
            "Owned.parse non-inline closure block",
            r#"
view struct Pair { a: str, b: str }
fn f(take raw: String, ext: str) -> Owned<Pair> {
    Owned.parse(raw, { |src| Pair { a: src, b: ext } })
}
"#,
            "E0409",
        ),
        (
            "Owned.parse local closure variable",
            r#"
view struct Pair { a: str, b: str }
fn f(take raw: String, ext: str) -> Owned<Pair> {
    let cb = |src: str| Pair { a: src, b: ext }
    Owned.parse(raw, cb)
}
"#,
            "E0409",
        ),
        (
            "unknown param from source",
            r#"
view struct Tok { kind: i32, text: str }
fn f(a: str, mut out: Vec<Tok> from nope) {}
"#,
            "E0409",
        ),
        (
            "unknown let from source",
            r#"
view struct Tok { kind: i32, text: str }
fn f() {
    let mut out: Vec<Tok> from nope = Vec.new()
    let _ = out.len()
}
"#,
            "E0409",
        ),
    ];
    for (name, src, expected) in cases {
        let codes = check_error_codes(src);
        assert!(
            codes.iter().any(|c| c == expected),
            "{name}: expected {expected}, got {codes:?}"
        );
    }
}
