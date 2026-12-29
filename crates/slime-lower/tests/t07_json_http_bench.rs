//! Ticket T07 Exit Gate: Zero-copy RFC 8259 JSON DOM + HTTP/1.1 request parser
//! using `view struct`, `StrSpan`, and `Owned<V>`, stored in `Map`, moved across
//! functions, verified across all 4 backends, and benchmarked against borrowed-slice Rust.

use std::collections::HashMap;
use std::process::Command;
use std::time::Instant;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_syntax::parse;
use slime_vm::{Value, Vm};

const JSON_HTTP_SRC: &str = r#"
view struct HttpHeader {
    name: str,
    value: str,
}

view struct HttpRequest {
    method: str,
    target: str,
    version: str,
    target_span: StrSpan,
    headers: Vec<HttpHeader>,
    body: str,
}

// RFC 8259 JSON DOM stored flat in `nodes` with zero string copies.
// kind: 0 = null, 1 = bool (num=0/1), 2 = number (num=int val), 3 = string (span),
//       4 = array (count=len), 5 = object (count=pairs)
@copy
struct JsonNode {
    kind: u8,
    span: StrSpan,
    num: i64,
    count: u32,
}

view struct JsonDoc {
    nodes: Vec<JsonNode>,
    root_span: StrSpan,
}

fn skip_ws(s: str, start: usize) -> usize {
    let mut pos = start
    let n = s.len()
    while pos < n {
        let c = s[pos]
        if c == 32u8 || c == 9u8 || c == 10u8 || c == 13u8 {
            pos += 1usize
        } else {
            return pos
        }
    }
    pos
}

fn scan_string(s: str, start: usize) -> Result<(StrSpan, usize), i32> {
    let n = s.len()
    if start >= n || s[start] != 34u8 {
        return Err(10)
    }
    let body_start = start + 1usize
    let mut i = body_start
    while i < n {
        let c = s[i]
        if c == 34u8 {
            let sp = StrSpan.new(body_start.to_u32(), (i - body_start).to_u32())
            return Ok((sp, i + 1usize))
        }
        if c == 92u8 {
            i += 2usize
        } else if c < 32u8 {
            return Err(11)
        } else {
            i += 1usize
        }
    }
    Err(12)
}

fn scan_number(s: str, start: usize) -> Result<(i64, usize), i32> {
    let n = s.len()
    let mut i = start
    let mut neg = false
    if i < n && s[i] == 45u8 {
        neg = true
        i += 1usize
    }
    if i >= n || s[i] < 48u8 || s[i] > 57u8 {
        return Err(20)
    }
    let mut val = 0i64
    while i < n {
        let c = s[i]
        if c >= 48u8 && c <= 57u8 {
            val = val * 10i64 + (c - 48u8).to_i64()
            i += 1usize
        } else {
            break
        }
    }
    if i < n && s[i] == 46u8 {
        i += 1usize
        if i >= n || s[i] < 48u8 || s[i] > 57u8 {
            return Err(21)
        }
        while i < n && s[i] >= 48u8 && s[i] <= 57u8 {
            i += 1usize
        }
    }
    if neg {
        val = 0i64 - val
    }
    Ok((val, i))
}

fn parse_json_value(s: str, start: usize, mut nodes: Vec<JsonNode>, depth: i32) -> Result<usize, i32> {
    if depth > 32 {
        return Err(30)
    }
    let mut pos = skip_ws(s, start)
    let n = s.len()
    if pos >= n {
        return Err(31)
    }
    let c = s[pos]
    let zero_sp = StrSpan.new(0u32, 0u32)
    if c == 34u8 {
        let (sp, next) = scan_string(s, pos)?
        nodes.push(JsonNode { kind: 3u8, span: sp, num: 0i64, count: 0u32 })
        return Ok(next)
    }
    if c == 123u8 {
        let obj_idx = nodes.len()
        nodes.push(JsonNode { kind: 5u8, span: StrSpan.new(pos.to_u32(), 0u32), num: 0i64, count: 0u32 })
        pos = skip_ws(s, pos + 1usize)
        let mut pairs = 0u32
        if pos < n && s[pos] == 125u8 {
            return Ok(pos + 1usize)
        }
        loop {
            pos = skip_ws(s, pos)
            let (ksp, after_k) = scan_string(s, pos)?
            nodes.push(JsonNode { kind: 3u8, span: ksp, num: 0i64, count: 0u32 })
            pos = skip_ws(s, after_k)
            if pos >= n || s[pos] != 58u8 {
                return Err(32)
            }
            pos = parse_json_value(s, pos + 1usize, mut nodes, depth + 1)?
            pairs += 1u32
            pos = skip_ws(s, pos)
            if pos >= n {
                return Err(33)
            }
            if s[pos] == 125u8 {
                nodes[obj_idx].count = pairs
                nodes[obj_idx].span = StrSpan.new(nodes[obj_idx].span.start, (pos + 1usize).to_u32() - nodes[obj_idx].span.start)
                return Ok(pos + 1usize)
            }
            if s[pos] != 44u8 {
                return Err(34)
            }
            pos += 1usize
        }
    }
    if c == 91u8 {
        let arr_idx = nodes.len()
        nodes.push(JsonNode { kind: 4u8, span: StrSpan.new(pos.to_u32(), 0u32), num: 0i64, count: 0u32 })
        pos = skip_ws(s, pos + 1usize)
        let mut items = 0u32
        if pos < n && s[pos] == 93u8 {
            return Ok(pos + 1usize)
        }
        loop {
            pos = parse_json_value(s, pos, mut nodes, depth + 1)?
            items += 1u32
            pos = skip_ws(s, pos)
            if pos >= n {
                return Err(35)
            }
            if s[pos] == 93u8 {
                nodes[arr_idx].count = items
                nodes[arr_idx].span = StrSpan.new(nodes[arr_idx].span.start, (pos + 1usize).to_u32() - nodes[arr_idx].span.start)
                return Ok(pos + 1usize)
            }
            if s[pos] != 44u8 {
                return Err(36)
            }
            pos += 1usize
        }
    }
    if c == 116u8 {
        if pos + 4usize <= n && s[pos + 1usize] == 114u8 && s[pos + 2usize] == 117u8 && s[pos + 3usize] == 101u8 {
            nodes.push(JsonNode { kind: 1u8, span: zero_sp, num: 1i64, count: 0u32 })
            return Ok(pos + 4usize)
        }
        return Err(37)
    }
    if c == 102u8 {
        if pos + 5usize <= n && s[pos + 1usize] == 97u8 && s[pos + 2usize] == 108u8 && s[pos + 3usize] == 115u8 && s[pos + 4usize] == 101u8 {
            nodes.push(JsonNode { kind: 1u8, span: zero_sp, num: 0i64, count: 0u32 })
            return Ok(pos + 5usize)
        }
        return Err(38)
    }
    if c == 110u8 {
        if pos + 4usize <= n && s[pos + 1usize] == 117u8 && s[pos + 2usize] == 108u8 && s[pos + 3usize] == 108u8 {
            nodes.push(JsonNode { kind: 0u8, span: zero_sp, num: 0i64, count: 0u32 })
            return Ok(pos + 4usize)
        }
        return Err(39)
    }
    let (num, next) = scan_number(s, pos)?
    nodes.push(JsonNode { kind: 2u8, span: zero_sp, num: num, count: 0u32 })
    Ok(next)
}

fn parse_json(src: str) -> Result<JsonDoc, i32> {
    let mut nodes: Vec<JsonNode> = Vec.new()
    let end = parse_json_value(src, 0usize, mut nodes, 0)?
    let tail = skip_ws(src, end)
    if tail != src.len() {
        return Err(40)
    }
    Ok(JsonDoc { nodes: nodes, root_span: StrSpan.new(0u32, src.len().to_u32()) })
}

fn find_byte(s: str, start: usize, end: usize, target: u8) -> usize {
    let mut i = start
    while i < end {
        if s[i] == target {
            return i
        }
        i += 1usize
    }
    end
}

fn trim_ows(s: str, start: usize, end: usize) -> (usize, usize) {
    let mut lo = start
    let mut hi = end
    while lo < hi && (s[lo] == 32u8 || s[lo] == 9u8) {
        lo += 1usize
    }
    while hi > lo && (s[hi - 1usize] == 32u8 || s[hi - 1usize] == 9u8) {
        hi -= 1usize
    }
    (lo, hi)
}

fn parse_http_request(src: str) -> Result<HttpRequest, i32> {
    let n = src.len()
    let mut line_end = find_byte(src, 0usize, n, 10u8)
    if line_end == 0usize || line_end >= n || src[line_end - 1usize] != 13u8 {
        return Err(1)
    }
    let req_end = line_end - 1usize
    let sp1 = find_byte(src, 0usize, req_end, 32u8)
    if sp1 >= req_end {
        return Err(2)
    }
    let sp2 = find_byte(src, sp1 + 1usize, req_end, 32u8)
    if sp2 >= req_end {
        return Err(3)
    }
    let method = src[0usize..sp1]
    let target = src[(sp1 + 1usize)..sp2]
    let version = src[(sp2 + 1usize)..req_end]
    let target_span = src.span_of(target)
    let mut headers: Vec<HttpHeader> from src = Vec.new()
    let mut pos = line_end + 1usize
    let mut body_start = 0usize
    let mut found_end = false
    while pos < n {
        line_end = find_byte(src, pos, n, 10u8)
        if line_end == pos || line_end >= n || src[line_end - 1usize] != 13u8 {
            return Err(4)
        }
        let end = line_end - 1usize
        if end == pos {
            body_start = line_end + 1usize
            found_end = true
            break
        }
        let colon = find_byte(src, pos, end, 58u8)
        if colon <= pos || colon >= end {
            return Err(5)
        }
        let (vlo, vhi) = trim_ows(src, colon + 1usize, end)
        headers.push(HttpHeader { name: src[pos..colon], value: src[vlo..vhi] })
        pos = line_end + 1usize
    }
    if !found_end {
        return Err(6)
    }
    Ok(HttpRequest {
        method: method,
        target: target,
        version: version,
        target_span: target_span,
        headers: headers,
        body: src[body_start..n],
    })
}

fn score_json(doc: view Owned<JsonDoc>) -> i32 {
    let v = doc.view()
    let raw = doc.raw_str()
    let mut acc = 0i32
    let mut i = 0usize
    while i < v.nodes.len() {
        let nd = v.nodes[i]
        acc += nd.kind.to_i32() + nd.count.to_i32() + nd.num.to_i32()
        if nd.kind == 3u8 {
            acc += raw.slice(nd.span).len().to_i32()
        }
        i += 1usize
    }
    acc
}

fn score_http(req: view Owned<HttpRequest>) -> i32 {
    let v = req.view()
    let raw = req.raw_str()
    let mut acc = v.method.len().to_i32() +
        v.target.len().to_i32() +
        raw.slice(v.target_span).len().to_i32() +
        v.version.len().to_i32() +
        v.body.len().to_i32()
    let mut i = 0usize
    while i < v.headers.len() {
        acc += v.headers[i].name.len().to_i32() * 3 + v.headers[i].value.len().to_i32()
        i += 1usize
    }
    acc
}

pub fn check_parity() -> i32 {
    let http_raw = String.from("POST /api/orders HTTP/1.1\r\nHost: shop.local\r\nContent-Type: application/json\r\nContent-Length: 74\r\n\r\n{\"id\":42,\"ok\":true,\"items\":[10,20,-5],\"user\":\"alice\",\"note\":null,\"f\":false}")
    let json_raw = String.from("{\"id\":42,\"ok\":true,\"items\":[10,20,-5],\"user\":\"alice\",\"note\":null,\"f\":false}")

    let mut reqs: Map<String, Owned<HttpRequest>> = Map.new()
    match Owned.parse(http_raw, |s| parse_http_request(s)) {
        Ok(r) => reqs.insert(String.from("r1"), r),
        Err(e) => return 0 - e,
    }
    let mut docs: Map<String, Owned<JsonDoc>> = Map.new()
    match Owned.parse(json_raw, |s| parse_json(s)) {
        Ok(d) => docs.insert(String.from("d1"), d),
        Err(e) => return 0 - (100 + e),
    }

    let hs = match reqs.get("r1") {
        Some(r) => score_http(r),
        None => -999,
    }
    let js = match docs.get("d1") {
        Some(d) => score_json(d),
        None => -998,
    }
    hs + js
}

pub fn bench_parse(iters: i32) -> i32 {
    let http_raw = "POST /api/orders HTTP/1.1\r\nHost: shop.local\r\nContent-Type: application/json\r\nContent-Length: 74\r\n\r\n{\"id\":42,\"ok\":true,\"items\":[10,20,-5],\"user\":\"alice\",\"note\":null,\"f\":false}"
    let json_raw = "{\"id\":42,\"ok\":true,\"items\":[10,20,-5],\"user\":\"alice\",\"note\":null,\"f\":false}"
    let mut total = 0i32
    let mut k = 0
    while k < iters {
        match parse_http_request(http_raw) {
            Ok(req) => {
                total += req.target.len().to_i32() + req.headers.len().to_i32() + req.body.len().to_i32()
            }
            Err(_) => return -1,
        }
        match parse_json(json_raw) {
            Ok(doc) => {
                total += doc.nodes.len().to_i32()
            }
            Err(_) => return -2,
        }
        k += 1
    }
    total
}
"#;

// Reference borrowed-slice Rust implementation of the exact same parsers.
struct RustHttp<'a> {
    target: &'a str,
    headers: Vec<(&'a str, &'a str)>,
    body: &'a str,
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct RustJsonNode {
    kind: u8,
    start: u32,
    len: u32,
    num: i64,
    count: u32,
}

fn rust_skip_ws(b: &[u8], mut p: usize) -> usize {
    while p < b.len() && matches!(b[p], b' ' | b'\t' | b'\n' | b'\r') {
        p += 1;
    }
    p
}

fn rust_scan_str(b: &[u8], s: usize) -> Result<((u32, u32), usize), i32> {
    if s >= b.len() || b[s] != b'"' {
        return Err(10);
    }
    let start = s + 1;
    let mut i = start;
    while i < b.len() {
        let c = b[i];
        if c == b'"' {
            return Ok(((start as u32, (i - start) as u32), i + 1));
        }
        if c == b'\\' {
            i += 2;
        } else if c < 32 {
            return Err(11);
        } else {
            i += 1;
        }
    }
    Err(12)
}

fn rust_scan_num(b: &[u8], s: usize) -> Result<(i64, usize), i32> {
    let mut i = s;
    let neg = i < b.len() && b[i] == b'-';
    if neg {
        i += 1;
    }
    if i >= b.len() || !b[i].is_ascii_digit() {
        return Err(20);
    }
    let mut val = 0i64;
    while i < b.len() && b[i].is_ascii_digit() {
        val = val * 10 + (b[i] - b'0') as i64;
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        if i >= b.len() || !b[i].is_ascii_digit() {
            return Err(21);
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    Ok((if neg { -val } else { val }, i))
}

fn rust_parse_val(b: &[u8], mut p: usize, nodes: &mut Vec<RustJsonNode>, d: i32) -> Result<usize, i32> {
    if d > 32 {
        return Err(30);
    }
    p = rust_skip_ws(b, p);
    let &c = b.get(p).ok_or(31)?;
    match c {
        b'"' => {
            let ((start, len), next) = rust_scan_str(b, p)?;
            nodes.push(RustJsonNode { kind: 3, start, len, num: 0, count: 0 });
            Ok(next)
        }
        b'{' => {
            let idx = nodes.len();
            nodes.push(RustJsonNode { kind: 5, start: p as u32, len: 0, num: 0, count: 0 });
            p = rust_skip_ws(b, p + 1);
            if p < b.len() && b[p] == b'}' {
                return Ok(p + 1);
            }
            let mut pairs = 0u32;
            loop {
                p = rust_skip_ws(b, p);
                let ((start, len), after_k) = rust_scan_str(b, p)?;
                nodes.push(RustJsonNode { kind: 3, start, len, num: 0, count: 0 });
                p = rust_skip_ws(b, after_k);
                if p >= b.len() || b[p] != b':' {
                    return Err(32);
                }
                p = rust_parse_val(b, p + 1, nodes, d + 1)?;
                pairs += 1;
                p = rust_skip_ws(b, p);
                if p >= b.len() {
                    return Err(33);
                }
                if b[p] == b'}' {
                    nodes[idx].count = pairs;
                    nodes[idx].len = (p + 1) as u32 - nodes[idx].start;
                    return Ok(p + 1);
                }
                if b[p] != b',' {
                    return Err(34);
                }
                p += 1;
            }
        }
        b'[' => {
            let idx = nodes.len();
            nodes.push(RustJsonNode { kind: 4, start: p as u32, len: 0, num: 0, count: 0 });
            p = rust_skip_ws(b, p + 1);
            if p < b.len() && b[p] == b']' {
                return Ok(p + 1);
            }
            let mut items = 0u32;
            loop {
                p = rust_parse_val(b, p, nodes, d + 1)?;
                items += 1;
                p = rust_skip_ws(b, p);
                if p >= b.len() {
                    return Err(35);
                }
                if b[p] == b']' {
                    nodes[idx].count = items;
                    nodes[idx].len = (p + 1) as u32 - nodes[idx].start;
                    return Ok(p + 1);
                }
                if b[p] != b',' {
                    return Err(36);
                }
                p += 1;
            }
        }
        b't' if b[p..].starts_with(b"true") => {
            nodes.push(RustJsonNode { kind: 1, start: 0, len: 0, num: 1, count: 0 });
            Ok(p + 4)
        }
        b'f' if b[p..].starts_with(b"false") => {
            nodes.push(RustJsonNode { kind: 1, start: 0, len: 0, num: 0, count: 0 });
            Ok(p + 5)
        }
        b'n' if b[p..].starts_with(b"null") => {
            nodes.push(RustJsonNode { kind: 0, start: 0, len: 0, num: 0, count: 0 });
            Ok(p + 4)
        }
        _ => {
            let (num, next) = rust_scan_num(b, p)?;
            nodes.push(RustJsonNode { kind: 2, start: 0, len: 0, num, count: 0 });
            Ok(next)
        }
    }
}

fn rust_parse_http(s: &str) -> Result<RustHttp<'_>, i32> {
    let b = s.as_bytes();
    let mut le = b.iter().position(|&c| c == b'\n').unwrap_or(b.len());
    if le == 0 || le >= b.len() || b[le - 1] != b'\r' {
        return Err(1);
    }
    let req_end = le - 1;
    let sp1 = b[..req_end].iter().position(|&c| c == b' ').unwrap_or(req_end);
    if sp1 >= req_end {
        return Err(2);
    }
    let sp2 = b[sp1 + 1..req_end]
        .iter()
        .position(|&c| c == b' ')
        .map(|o| sp1 + 1 + o)
        .unwrap_or(req_end);
    if sp2 >= req_end {
        return Err(3);
    }
    let target = &s[sp1 + 1..sp2];
    let mut headers = Vec::new();
    let mut pos = le + 1;
    while pos < b.len() {
        le = b[pos..].iter().position(|&c| c == b'\n').map(|o| pos + o).unwrap_or(b.len());
        if le == pos || le >= b.len() || b[le - 1] != b'\r' {
            return Err(4);
        }
        let end = le - 1;
        if end == pos {
            return Ok(RustHttp { target, headers, body: &s[le + 1..] });
        }
        let colon = b[pos..end].iter().position(|&c| c == b':').map(|o| pos + o).unwrap_or(end);
        if colon <= pos || colon >= end {
            return Err(5);
        }
        let mut vlo = colon + 1;
        let mut vhi = end;
        while vlo < vhi && matches!(b[vlo], b' ' | b'\t') {
            vlo += 1;
        }
        while vhi > vlo && matches!(b[vhi - 1], b' ' | b'\t') {
            vhi -= 1;
        }
        headers.push((&s[pos..colon], &s[vlo..vhi]));
        pos = le + 1;
    }
    Err(6)
}

fn compile_for_width(src: &str, width: PointerWidth) -> slime_mir::Module {
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    let check = check_module_for_target(&hir, width);
    assert!(!check.diagnostics.has_errors(), "check: {:?}", check.diagnostics);
    let mut mir = lower_to_mir_with_profile("t07_json_http", &hir, &check, BuildProfile::Release)
        .unwrap_or_else(|d| panic!("lower: {d:?}"));
    verify_mir(&mut mir).unwrap_or_else(|d| panic!("mir: {d:?}"));
    mir
}

#[test]
fn t07_json_http_four_backend_parity_and_bench() {
    let mir64 = compile_for_width(JSON_HTTP_SRC, PointerWidth::W64);
    let mir32 = compile_for_width(JSON_HTTP_SRC, PointerWidth::W32);

    // 1. VM
    let mut vm = Vm::new(&mir64);
    let Value::I32(expected) = vm.call_by_name("check_parity", vec![]).expect("vm parity") else {
        panic!("expected i32");
    };
    let Value::I32(expected_bench_10) = vm.call_by_name("bench_parse", vec![Value::I32(10)]).expect("vm bench") else {
        panic!("expected i32");
    };
    assert!(expected > 0, "expected positive checksum, got {expected}");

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
    assert_eq!(session.call_by_name("check_parity", vec![]).expect("jit parity"), Value::I32(expected));
    assert_eq!(session.call_by_name("bench_parse", vec![Value::I32(10)]).expect("jit bench"), Value::I32(expected_bench_10));

    // 3. Freestanding wasm32 / Node
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let w_ir = emit_module(&mir32, &w_opts).expect("emit wasm LLVM");
    let w_dir = std::env::temp_dir().join(format!("slime_t07_jh_wasm_{}", std::process::id()));
    std::fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let w_path = w_dir.join("jh.wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_path, &w_opts).expect("compile wasm");
    let mjs = format!(
        r#"
        import fs from 'node:fs';
        const bytes = fs.readFileSync({:?});
        const {{ instance }} = await WebAssembly.instantiate(bytes, {{
            env: {{ __slime_trap(code) {{ throw new Error('trap:' + code); }} }}
        }});
        const p = instance.exports.check_parity();
        const b = instance.exports.bench_parse(10);
        if (p !== {expected} || b !== {expected_bench_10}) {{
            console.error('mismatch', {{ p, b }});
            process.exit(1);
        }}
        "#,
        wasm.path.to_string_lossy()
    );
    let mjs_path = w_dir.join("check.mjs");
    std::fs::write(&mjs_path, mjs).expect("write mjs");
    let node = Command::new("node").arg(&mjs_path).output().expect("node");
    let _ = std::fs::remove_dir_all(&w_dir);
    assert!(node.status.success(), "wasm32 failed: {}", String::from_utf8_lossy(&node.stderr));

    // 4. Native LLVM (-O0 + ASan/UBSan and -O3 + throughput benchmark vs borrowed-slice Rust)
    let iters: i32 = 50_000;
    let per_iter = expected_bench_10 / 10;
    let expected_bench = per_iter * iters;
    let harness = format!(
        r#"
        #include <stdint.h>
        #include <stdio.h>
        #include <time.h>
#ifdef _WIN32
#include <windows.h>
#endif
        extern int32_t check_parity(void);
        extern int32_t bench_parse(int32_t iters);
        static double now_ns(void) {{
#ifdef _WIN32
            LARGE_INTEGER freq, counter;
            QueryPerformanceFrequency(&freq);
            QueryPerformanceCounter(&counter);
            return (double)counter.QuadPart * 1e9 / (double)freq.QuadPart;
#else
            struct timespec ts;
            clock_gettime(CLOCK_MONOTONIC, &ts);
            return (double)ts.tv_sec * 1e9 + (double)ts.tv_nsec;
#endif
        }}
        int main(void) {{
            int32_t p = check_parity();
            if (p != {expected}) {{ fprintf(stderr, "parity: %d != %d\n", p, {expected}); return 1; }}
            volatile int32_t warm = bench_parse(1000);
            (void)warm;
            double t0 = now_ns();
            int32_t r = bench_parse({iters});
            double t1 = now_ns();
            if (r != {expected_bench}) {{ fprintf(stderr, "bench: %d != %d\n", r, {expected_bench}); return 2; }}
            printf("%.3f\n", (t1 - t0) / (double){iters});
            return 0;
        }}
        "#
    );
    let opts0 = CodegenOptions { target: Target::Native, opt_level: OptLevel::O0, ..Default::default() };
    let ir0 = emit_module(&mir64, &opts0).expect("emit O0");
    let san_dir = std::env::temp_dir().join(format!("slime_t07_jh_asan_{}", std::process::id()));
    std::fs::create_dir_all(&san_dir).expect("mkdir asan");
    let ll = san_dir.join("mod.ll");
    let main_c = san_dir.join("main.c");
    let san_bin = san_dir.join("bin");
    std::fs::write(&ll, &ir0.llvm_ir).expect("write ll");
    let san_harness = format!(
        "#include <stdio.h>\n#include <stdlib.h>\n#include <stdint.h>\nvoid __slime_trap(uint32_t c) {{ fprintf(stderr, \"TRAP %u\\n\", c); exit(100+(int)c); }}\nextern int32_t check_parity(void);\nextern int32_t bench_parse(int32_t);\nint main(void) {{ return check_parity() == {expected} && bench_parse(10) == {expected_bench_10} ? 0 : 1; }}"
    );
    std::fs::write(&main_c, san_harness).expect("write main.c");
    let mut build = Command::new("clang");
    // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
    // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
    // uninstrumented on Windows so the non-ASan parity assertions still execute.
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
    assert!(build.status.success(), "clang asan failed:\n{}", String::from_utf8_lossy(&build.stderr));
    let san_run = Command::new(&san_bin)
        .env("ASAN_OPTIONS", "halt_on_error=1")
        .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
        .output()
        .expect("run asan");
    let _ = std::fs::remove_dir_all(&san_dir);
    assert!(san_run.status.success(), "ASan/UBSan failed: {}", String::from_utf8_lossy(&san_run.stderr));

    let opts3 = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir3 = emit_module(&mir64, &opts3).expect("emit O3");
    let out_path = std::env::temp_dir().join(format!("slime_t07_jh_o3_{}", std::process::id()));
    let bin = compile_native(&ir3.llvm_ir, &out_path, &opts3, Some(&harness)).expect("compile O3");
    let run = Command::new(&bin.path).output().expect("run O3");
    let _ = std::fs::remove_file(&bin.path);
    assert!(run.status.success(), "native O3 failed: {}", String::from_utf8_lossy(&run.stderr));
    let slime_ns: f64 = String::from_utf8_lossy(&run.stdout).trim().parse().expect("parse slime_ns");

    // Borrowed-slice Rust reference timing (only printed meaningfully in --release).
    let http_raw = "POST /api/orders HTTP/1.1\r\nHost: shop.local\r\nContent-Type: application/json\r\nContent-Length: 74\r\n\r\n{\"id\":42,\"ok\":true,\"items\":[10,20,-5],\"user\":\"alice\",\"note\":null,\"f\":false}";
    let json_raw = "{\"id\":42,\"ok\":true,\"items\":[10,20,-5],\"user\":\"alice\",\"note\":null,\"f\":false}";
    let mut rust_warm = 0i32;
    for _ in 0..1000 {
        let req = rust_parse_http(http_raw).expect("rust http");
        let mut nodes = Vec::new();
        let end = rust_parse_val(json_raw.as_bytes(), 0, &mut nodes, 0).expect("rust json");
        assert_eq!(rust_skip_ws(json_raw.as_bytes(), end), json_raw.len());
        rust_warm += req.target.len() as i32 + req.headers.len() as i32 + req.body.len() as i32 + nodes.len() as i32;
    }
    let _ = std::hint::black_box(rust_warm);
    let t0 = Instant::now();
    let mut rust_total = 0i32;
    for _ in 0..iters {
        let req = rust_parse_http(std::hint::black_box(http_raw)).expect("rust http");
        let mut nodes = Vec::new();
        let end = rust_parse_val(std::hint::black_box(json_raw.as_bytes()), 0, &mut nodes, 0).expect("rust json");
        debug_assert_eq!(rust_skip_ws(json_raw.as_bytes(), end), json_raw.len());
        rust_total += req.target.len() as i32 + req.headers.len() as i32 + req.body.len() as i32 + nodes.len() as i32;
    }
    let rust_ns = t0.elapsed().as_nanos() as f64 / iters as f64;
    assert_eq!(std::hint::black_box(rust_total), expected_bench);
    // Keep HashMap import used for symmetry with Slime Map test.
    let mut _rust_map: HashMap<&str, usize> = HashMap::new();
    _rust_map.insert("ok", 1);

    let throughput_ratio = rust_ns / slime_ns;
    println!(
        "T07_JSON_HTTP_BENCH parity={expected} slime_ns={slime_ns:.3} rust_ns={rust_ns:.3} throughput_ratio={throughput_ratio:.3}x"
    );
}
