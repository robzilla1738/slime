//! Generates static built-in operation, capability, and handle tables from
//! `contracts/v007_ops.toml` so checker, diagnostic hints, context lookups,
//! and reference docs share one canonical source of truth.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug)]
enum Value {
    Str(String),
    Int(i64),
    Bool(bool),
    Arr(Vec<String>),
    Table(BTreeMap<String, String>),
}

impl Value {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }

    fn as_arr(&self) -> Option<&[String]> {
        match self {
            Self::Arr(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    fn as_table(&self) -> Option<&BTreeMap<String, String>> {
        match self {
            Self::Table(map) => Some(map),
            _ => None,
        }
    }
}

#[derive(Default)]
struct ParsedContract {
    ops: Vec<BTreeMap<String, Value>>,
    builtins: Vec<BTreeMap<String, Value>>,
    handles: BTreeMap<String, BTreeMap<String, Value>>,
    builtin_caps: BTreeMap<String, BTreeMap<String, Value>>,
}

struct BuiltinRow {
    receiver: String,
    method: String,
    kind: String,
    signature: String,
    params: Vec<String>,
    returns: String,
    min_args: usize,
    max_args: usize,
    type_arity: usize,
    mutates: bool,
    consumes: bool,
    cap: String,
    example: String,
    targets: Vec<String>,
    doc: String,
    std_mod: String,
    std_helper: bool,
    op_id: u32,
}

fn strip_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn parse_string(raw: &str) -> String {
    let s = raw.trim();
    let Some(inner) = s.strip_prefix('"').and_then(|u| u.strip_suffix('"')) else {
        panic!("expected quoted TOML string, got: {raw}");
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next().expect("dangling escape in TOML string") {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                other => panic!("unsupported TOML escape \\{other} in: {raw}"),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn split_top_level(inner: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut in_str = false;
    let mut escaped = false;
    let mut start = 0usize;
    for (idx, ch) in inner.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == ',' {
            let piece = inner[start..idx].trim();
            if !piece.is_empty() {
                parts.push(piece);
            }
            start = idx + 1;
        }
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn parse_value(raw: &str) -> Value {
    let v = raw.trim();
    if v.starts_with('"') {
        return Value::Str(parse_string(v));
    }
    if v == "true" {
        return Value::Bool(true);
    }
    if v == "false" {
        return Value::Bool(false);
    }
    if let Some(inner) = v.strip_prefix('[').and_then(|u| u.strip_suffix(']')) {
        let items = split_top_level(inner).into_iter().map(parse_string).collect();
        return Value::Arr(items);
    }
    if let Some(inner) = v.strip_prefix('{').and_then(|u| u.strip_suffix('}')) {
        let mut map = BTreeMap::new();
        for pair in split_top_level(inner) {
            let (k, val) = pair.split_once('=').expect("invalid inline table entry");
            map.insert(k.trim().to_owned(), parse_string(val));
        }
        return Value::Table(map);
    }
    if let Ok(n) = v.parse::<i64>() {
        return Value::Int(n);
    }
    panic!("unsupported TOML value: {raw}");
}

fn parse_contract(text: &str) -> ParsedContract {
    let mut parsed = ParsedContract::default();
    let mut section = String::new();
    let mut current_arr_item: Option<(String, BTreeMap<String, Value>)> = None;

    let flush_item = |parsed: &mut ParsedContract, item: Option<(String, BTreeMap<String, Value>)>| {
        if let Some((name, map)) = item {
            match name.as_str() {
                "ops" => parsed.ops.push(map),
                "builtins" => parsed.builtins.push(map),
                _ => {}
            }
        }
    };

    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let line = strip_comment(lines[i]).trim();
        i += 1;
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix("[[").and_then(|u| u.strip_suffix("]]")) {
            flush_item(&mut parsed, current_arr_item.take());
            section.clear();
            current_arr_item = Some((name.trim().to_owned(), BTreeMap::new()));
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|u| u.strip_suffix(']')) {
            flush_item(&mut parsed, current_arr_item.take());
            section = name.trim().to_owned();
            continue;
        }
        let Some((raw_k, raw_v)) = line.split_once('=') else {
            panic!("expected key = value in contracts/v007_ops.toml, got: {line}");
        };
        let key = raw_k.trim().to_owned();
        let mut val_str = raw_v.trim().to_owned();
        if val_str.starts_with('[') && !val_str.ends_with(']') {
            while i < lines.len() {
                let next = strip_comment(lines[i]).trim();
                i += 1;
                if next.is_empty() {
                    continue;
                }
                val_str.push(' ');
                val_str.push_str(next);
                if next.ends_with(']') {
                    break;
                }
            }
        }
        let value = parse_value(&val_str);
        if let Some((_, ref mut map)) = current_arr_item {
            map.insert(key, value);
        } else if let Some(handle) = section.strip_prefix("handles.") {
            parsed
                .handles
                .entry(handle.to_owned())
                .or_default()
                .insert(key, value);
        } else if let Some(cap) = section.strip_prefix("builtin_caps.") {
            parsed
                .builtin_caps
                .entry(cap.to_owned())
                .or_default()
                .insert(key, value);
        }
    }
    flush_item(&mut parsed, current_arr_item.take());
    parsed
}

fn split_param_type(arg: &str) -> String {
    match arg.split_once(':') {
        Some((_, ty)) => ty.trim().to_owned(),
        None => arg.trim().to_owned(),
    }
}

fn owner_from_op(op: &BTreeMap<String, Value>) -> String {
    let cap = op.get("cap").and_then(Value::as_str).unwrap_or("");
    let sig = op.get("signature").and_then(Value::as_str).unwrap_or("");
    if let Some((prefix, _)) = sig.split_once('.') {
        let base = prefix.split('<').next().unwrap_or(prefix).trim();
        if !base.is_empty() && !base.contains(' ') {
            return base.to_owned();
        }
    }
    cap.to_owned()
}

fn targets_from_backends(backends: &BTreeMap<String, String>) -> Vec<String> {
    let mut out = Vec::new();
    for (bk, target) in [
        ("vm", "vm"),
        ("cranelift", "jit"),
        ("llvm", "native"),
        ("wasm", "wasm"),
    ] {
        if let Some(status) = backends.get(bk) {
            if status == "supported" || status == "memory_only" {
                out.push(target.to_owned());
            }
        }
    }
    out
}

fn validate_and_collect_rows(parsed: &ParsedContract) -> Vec<BuiltinRow> {
    let mut rows = Vec::new();
    let mut seen_keys = BTreeSet::new();
    let valid_kinds: BTreeSet<&str> = ["method", "static", "ctor", "free", "cap", "handle", "scope"]
        .into_iter()
        .collect();
    let valid_targets: BTreeSet<&str> = ["vm", "jit", "native", "wasm", "gpu"]
        .into_iter()
        .collect();

    for op in &parsed.ops {
        let status = op.get("status").and_then(Value::as_str).unwrap_or("");
        if status != "active" {
            continue;
        }
        let op_id = op.get("id").and_then(Value::as_i64).unwrap_or(0) as u32;
        let cap = op.get("cap").and_then(Value::as_str).unwrap_or("").to_owned();
        let method = op.get("method").and_then(Value::as_str).unwrap_or("").to_owned();
        let receiver_kind = op.get("receiver").and_then(Value::as_str).unwrap_or("");
        if receiver_kind == "scope" {
            continue;
        }
        let owner = owner_from_op(op);
        let signature = op
            .get("signature")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let args = op
            .get("args")
            .and_then(Value::as_arr)
            .map(|a| a.iter().map(|s| split_param_type(s)).collect::<Vec<_>>())
            .unwrap_or_default();
        let returns = op
            .get("returns")
            .and_then(Value::as_str)
            .unwrap_or("()")
            .to_owned();
        let borrow_mode = op.get("borrow_mode").and_then(Value::as_str).unwrap_or("");
        let mutates = matches!(borrow_mode, "borrow_mut_self" | "borrow_mut_buf")
            || signature.contains("(mut self");
        let consumes = borrow_mode == "take_self" || signature.contains("(take self");
        let kind = match receiver_kind {
            "cap" => "cap",
            "static" => "static",
            "handle" | "listener_handle" | "stream_handle" | "stmt_handle" | "tx_handle"
            | "rows_handle" => "handle",
            _ => "method",
        }
        .to_owned();
        let targets = op
            .get("backends")
            .and_then(Value::as_table)
            .map(targets_from_backends)
            .unwrap_or_default();
        let key = (owner.clone(), method.clone(), kind.clone());
        if !seen_keys.insert(key.clone()) {
            panic!("duplicate op entry in contracts/v007_ops.toml: {key:?}");
        }
        let mut example = String::new();
        if let Some(pos_path) = op.get("positive_example").and_then(Value::as_str) {
            let full = std::path::PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(pos_path);
            if let Ok(content) = fs::read_to_string(&full) {
                example = content.trim().to_owned();
            }
        }
        rows.push(BuiltinRow {
            receiver: owner,
            method,
            kind,
            signature,
            min_args: args.len(),
            max_args: args.len(),
            params: args,
            returns,
            type_arity: 0,
            mutates,
            consumes,
            cap,
            example,
            targets,
            doc: String::new(),
            std_mod: String::new(),
            std_helper: false,
            op_id,
        });
    }

    for item in &parsed.builtins {
        let receivers: Vec<String> = if let Some(list) = item.get("receivers").and_then(Value::as_arr) {
            list.to_vec()
        } else {
            let one = item
                .get("receiver")
                .and_then(Value::as_str)
                .expect("[[builtins]] requires `receiver` or `receivers`");
            vec![one.to_owned()]
        };
        let method = item
            .get("method")
            .and_then(Value::as_str)
            .expect("[[builtins]] requires `method`")
            .to_owned();
        let kind = item
            .get("kind")
            .and_then(Value::as_str)
            .expect("[[builtins]] requires `kind`")
            .to_owned();
        assert!(
            valid_kinds.contains(kind.as_str()),
            "invalid builtin kind `{kind}` on {method}"
        );
        let signature_tmpl = item
            .get("signature")
            .and_then(Value::as_str)
            .expect("[[builtins]] requires `signature`");
        let params: Vec<String> = item
            .get("params")
            .and_then(Value::as_arr)
            .map(|a| a.to_vec())
            .unwrap_or_default();
        let returns_tmpl = item
            .get("returns")
            .and_then(Value::as_str)
            .unwrap_or("Unit");
        let min_args = item
            .get("min_args")
            .and_then(Value::as_i64)
            .map(|n| n as usize)
            .unwrap_or(params.len());
        let max_args = item
            .get("max_args")
            .and_then(Value::as_i64)
            .map(|n| n as usize)
            .unwrap_or(params.len());
        assert!(min_args <= max_args, "min_args > max_args on {method}");
        let type_arity = item
            .get("type_arity")
            .and_then(Value::as_i64)
            .unwrap_or(0) as usize;
        let mutates = item.get("mutates").and_then(Value::as_bool).unwrap_or(false);
        let consumes = item.get("consumes").and_then(Value::as_bool).unwrap_or(false);
        let cap = item
            .get("cap")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let example_tmpl = item
            .get("example")
            .and_then(Value::as_str)
            .expect("[[builtins]] requires `example`");
        let targets: Vec<String> = item
            .get("targets")
            .and_then(Value::as_arr)
            .expect("[[builtins]] requires `targets`")
            .to_vec();
        for t in &targets {
            assert!(
                valid_targets.contains(t.as_str()),
                "invalid target `{t}` on {method}"
            );
        }
        let doc = item
            .get("doc")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let std_mod = item
            .get("std_mod")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        let std_helper = item.get("std_helper").is_some_and(|value| {
            value.as_bool().expect("std_helper must be a boolean")
        });
        assert!(
            !std_helper || (!std_mod.is_empty() && matches!(kind.as_str(), "method" | "static")),
            "std_helper requires std_mod and a method or static declaration on {method}"
        );

        for receiver in receivers {
            let expand = |s: &str| s.replace("{R}", &receiver);
            let row_params: Vec<String> = params.iter().map(|p| expand(p)).collect();
            let key = (receiver.clone(), method.clone(), kind.clone());
            if !seen_keys.insert(key.clone()) {
                panic!("duplicate builtin entry in contracts/v007_ops.toml: {key:?}");
            }
            rows.push(BuiltinRow {
                signature: expand(signature_tmpl),
                params: row_params,
                returns: expand(returns_tmpl),
                example: expand(example_tmpl),
                receiver,
                method: method.clone(),
                kind: kind.clone(),
                min_args,
                max_args,
                type_arity,
                mutates,
                consumes,
                cap: cap.clone(),
                targets: targets.clone(),
                doc: doc.clone(),
                std_mod: std_mod.clone(),
                std_helper,
                op_id: 0,
            });
        }
    }

    rows
}

fn rust_str(s: &str) -> String {
    format!("{s:?}")
}

fn rust_str_slice(items: &[String]) -> String {
    let mut out = String::from("&[");
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{}", rust_str(item));
    }
    out.push(']');
    out
}

fn generate_code(parsed: &ParsedContract, rows: &[BuiltinRow]) -> String {
    let mut out = String::new();
    out.push_str("/// Generated from `contracts/v007_ops.toml` by `build.rs`.\n");
    out.push_str("pub const ALL_BUILTINS: &[BuiltinEntry] = &[\n");
    for row in rows {
        let kind_variant = match row.kind.as_str() {
            "method" => "BuiltinKind::Method",
            "static" => "BuiltinKind::Static",
            "ctor" => "BuiltinKind::Ctor",
            "free" => "BuiltinKind::Free",
            "cap" => "BuiltinKind::Cap",
            "handle" => "BuiltinKind::Handle",
            other => panic!("unexpected kind {other}"),
        };
        let _ = writeln!(
            out,
            "    BuiltinEntry {{ receiver: {}, method: {}, kind: {kind_variant}, signature: {}, params: {}, returns: {}, min_args: {}, max_args: {}, type_arity: {}, mutates: {}, consumes: {}, cap: {}, example: {}, targets: {}, doc: {}, std_mod: {}, op_id: {} }},",
            rust_str(&row.receiver),
            rust_str(&row.method),
            rust_str(&row.signature),
            rust_str_slice(&row.params),
            rust_str(&row.returns),
            row.min_args,
            row.max_args,
            row.type_arity,
            row.mutates,
            row.consumes,
            rust_str(&row.cap),
            rust_str(&row.example),
            rust_str_slice(&row.targets),
            rust_str(&row.doc),
            rust_str(&row.std_mod),
            row.op_id,
        );
    }
    out.push_str("];\n\n");

    let mut methods_by_type: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut helpers_by_method: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut std_mods_by_method: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut mutating_methods = BTreeSet::new();
    let mut consuming_handle_methods = BTreeSet::new();
    let mut cap_methods: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for row in rows {
        if !matches!(row.kind.as_str(), "free" | "ctor") {
            let list = methods_by_type.entry(row.receiver.as_str()).or_default();
            if !list.contains(&row.method.as_str()) {
                list.push(row.method.as_str());
            }
        }
        if !row.std_mod.is_empty() && matches!(row.kind.as_str(), "method" | "static") {
            std_mods_by_method
                .entry(row.method.as_str())
                .or_default()
                .insert(row.std_mod.as_str());
        }
        if row.std_helper {
            helpers_by_method
                .entry(row.method.as_str())
                .or_default()
                .insert(row.std_mod.as_str());
        }
        if row.mutates && row.kind != "cap" && row.kind != "static" {
            mutating_methods.insert(row.method.as_str());
        }
        if row.consumes && row.kind == "handle" {
            consuming_handle_methods.insert((row.receiver.as_str(), row.method.as_str()));
        }
        if row.kind == "cap" && !row.cap.is_empty() {
            let list = cap_methods.entry(row.cap.as_str()).or_default();
            if !list.contains(&row.method.as_str()) {
                list.push(row.method.as_str());
            }
        }
    }

    out.push_str("/// Generated method name lookup per receiver type (zero unimplemented entries).\n");
    out.push_str("pub fn methods_for_type(receiver: &str) -> &'static [&'static str] {\n");
    out.push_str("    match receiver {\n");
    for (recv, methods) in &methods_by_type {
        let joined = methods
            .iter()
            .map(|m| rust_str(m))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "        {} => &[{joined}],", rust_str(recv));
    }
    out.push_str("        _ => &[],\n");
    out.push_str("    }\n}\n\n");
    for (name, docs, modules) in [
        ("std_modules_for_method", "all implicit method implementations", std_mods_by_method),
        ("std_helper_modules_for_method", "private helpers used by compiler intrinsics", helpers_by_method),
    ] {
        let _ = writeln!(out, "/// Returns embedded modules providing {docs}.");
        let _ = writeln!(out, "pub fn {name}(method: &str) -> &'static [&'static str] {{");
        if modules.is_empty() {
            out.push_str("    let _ = method;\n    &[]\n}\n\n");
            continue;
        }
        out.push_str("    match method {\n");
        for (method, mods) in modules {
            let joined = mods.iter().map(|m| rust_str(m)).collect::<Vec<_>>().join(", ");
            let _ = writeln!(out, "        {} => &[{joined}],", rust_str(method));
        }
        out.push_str("        _ => &[],\n    }\n}\n\n");
    }

    out.push_str("/// Generated handle specifications from `[handles.*]`.\n");
    out.push_str("pub const BUILTIN_HANDLES: &[HandleSpec] = &[\n");
    for (name, spec) in &parsed.handles {
        let cap = spec.get("cap").and_then(Value::as_str).unwrap_or("");
        let linear = spec.get("linear").and_then(Value::as_bool).unwrap_or(true);
        let is_copy = spec.get("copy").and_then(Value::as_bool).unwrap_or(false);
        let is_send = spec.get("send").and_then(Value::as_bool).unwrap_or(false);
        let _ = writeln!(
            out,
            "    HandleSpec {{ name: {}, cap: {}, linear: {linear}, is_copy: {is_copy}, is_send: {is_send} }},",
            rust_str(name),
            rust_str(cap),
        );
    }
    out.push_str("];\n\n");

    out.push_str("/// Returns `true` when `(handle, method)` linearly consumes the handle (`take self`).\n");
    out.push_str("pub fn is_consuming_handle_method(handle: &str, method: &str) -> bool {\n");
    if consuming_handle_methods.is_empty() {
        out.push_str("    let _ = (handle, method);\n    false\n}\n\n");
    } else {
        out.push_str("    matches!((handle, method),\n");
        for (idx, (h, m)) in consuming_handle_methods.iter().enumerate() {
            let prefix = if idx == 0 { "        " } else { "        | " };
            let _ = writeln!(out, "{prefix}({}, {})", rust_str(h), rust_str(m));
        }
        out.push_str("    )\n}\n\n");
    }

    out.push_str("/// Returns `true` when a generated built-in method requires mutable receiver access.\n");
    out.push_str("pub fn is_mutating_builtin_method(method: &str) -> bool {\n");
    if mutating_methods.is_empty() {
        out.push_str("    let _ = method;\n    false\n}\n\n");
    } else {
        out.push_str("    matches!(method, ");
        for (idx, m) in mutating_methods.iter().enumerate() {
            if idx > 0 {
                out.push_str(" | ");
            }
            let _ = write!(out, "{}", rust_str(m));
        }
        out.push_str(")\n}\n\n");
    }

    out.push_str("/// Generated capability specifications from `[builtin_caps.*]` and `[[ops]]`/`[[builtins]]`.\n");
    out.push_str("pub const BUILTIN_CAP_SPECS: &[CapSpec] = &[\n");
    for (name, spec) in &parsed.builtin_caps {
        let mut methods: Vec<String> = cap_methods
            .get(name.as_str())
            .map(|ms| ms.iter().map(|s| (*s).to_owned()).collect())
            .unwrap_or_default();
        if let Some(extra) = spec.get("methods").and_then(Value::as_arr) {
            for m in extra {
                if !methods.contains(m) {
                    methods.push(m.clone());
                }
            }
        }
        let ctors = spec
            .get("provider_ctors")
            .and_then(Value::as_arr)
            .unwrap_or(&[]);
        let values = spec
            .get("provider_values")
            .and_then(Value::as_arr)
            .unwrap_or(&[]);
        let runtime_active = spec
            .get("runtime_active")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let _ = writeln!(
            out,
            "    CapSpec {{ name: {}, methods: {}, provider_ctors: {}, provider_values: {}, runtime_active: {runtime_active} }},",
            rust_str(name),
            rust_str_slice(&methods),
            rust_str_slice(ctors),
            rust_str_slice(values),
        );
    }
    out.push_str("];\n");
    out
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let contract_path = manifest_dir.join("../../contracts/v007_ops.toml");
    println!("cargo:rerun-if-changed={}", contract_path.display());

    let text = fs::read_to_string(&contract_path).expect("read contracts/v007_ops.toml");
    let parsed = parse_contract(&text);
    let rows = validate_and_collect_rows(&parsed);
    let generated = generate_code(&parsed, &rows);

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("builtins_gen.rs"), generated).expect("write builtins_gen.rs");
}
