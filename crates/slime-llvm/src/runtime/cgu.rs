//! Deterministic, package-aware LLVM IR partitioner for parallel native codegen
//! and per-unit incremental object caching without requiring `llvm-split`.
use std::collections::{BTreeMap, BTreeSet};

use crate::emit::CodegenError;

/// Minimum IR size and function count before `--codegen-units auto` splits a module.
const AUTO_MIN_IR_BYTES: usize = 256 * 1024;
const AUTO_MIN_FUNCTIONS: usize = 16;
const AUTO_BYTES_PER_UNIT: usize = 128 * 1024;

/// Choose the codegen-unit count for `--codegen-units auto` (and the default build mode).
/// Tiny programs (such as `hello`) stay single-unit so binary size and cold latency never grow.
pub fn auto_codegen_units(llvm_ir: &str, max_units: usize) -> usize {
    if max_units <= 1 || llvm_ir.len() < AUTO_MIN_IR_BYTES || has_debug_cu(llvm_ir) {
        return 1;
    }
    let fn_count = llvm_ir.lines().filter(|l| l.starts_with("define ")).count();
    if fn_count < AUTO_MIN_FUNCTIONS {
        return 1;
    }
    max_units
        .min(8)
        .min(fn_count)
        .min((llvm_ir.len() / AUTO_BYTES_PER_UNIT).max(2))
}

struct IrGlobal<'a> {
    name: &'a str,
    line: &'a str,
    rhs: &'a str,
    is_duplicable_const: bool,
    is_internal: bool,
}

struct IrDecl<'a> {
    name: &'a str,
    line: &'a str,
}

struct IrFn<'a> {
    name: &'a str,
    header: &'a str,
    is_internal: bool,
    text: &'a str,
    refs: BTreeSet<&'a str>,
}

/// Partition emitted LLVM IR into up to `count` standalone translation units.
/// Returns `Ok(None)` when the IR contains constructs that require a single unit
/// or external `llvm-split` (debug info, inline module asm, aliases, sections, comdats).
/// Partitioned LLVM IR units together with the exact unquoted `orig -> mangled`
/// rename map for internal/private symbols promoted across codegen units.
pub struct PartitionedIr {
    pub units: Vec<String>,
    pub renames: BTreeMap<String, String>,
}

pub fn partition_module_ir(
    llvm_ir: &str,
    count: usize,
    is_windows: bool,
) -> Result<Option<Vec<String>>, CodegenError> {
    Ok(partition_module_ir_with_renames(llvm_ir, count, is_windows)?.map(|p| p.units))
}

/// Partition emitted LLVM IR and also return the exact unquoted `orig -> mangled`
/// rename map for internal/private symbols promoted across codegen units.
pub fn partition_module_ir_with_renames(
    llvm_ir: &str,
    count: usize,
    is_windows: bool,
) -> Result<Option<PartitionedIr>, CodegenError> {
    if count <= 1 || has_unsupported_construct(llvm_ir) {
        return Ok(None);
    }

    let mut header_lines = Vec::new();
    let mut trailer_lines = Vec::new();
    let mut globals: Vec<IrGlobal<'_>> = Vec::new();
    let mut declares: Vec<IrDecl<'_>> = Vec::new();
    let mut functions: Vec<IrFn<'_>> = Vec::new();

    let mut offset = 0usize;
    let bytes = llvm_ir.as_bytes();
    while offset < bytes.len() {
        let line_start = offset;
        let line_end = bytes[offset..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |rel| offset + rel);
        let next_offset = (line_end + 1).min(bytes.len());
        let line = llvm_ir[line_start..line_end].strip_suffix('\r').unwrap_or(&llvm_ir[line_start..line_end]);
        offset = next_offset;
        if line.is_empty() {
            continue;
        }
        if line.starts_with("define ") {
            if !line.ends_with('{') {
                return Ok(None);
            }
            let Some(name) = first_symbol(line) else {
                return Ok(None);
            };
            let mut closed = false;
            let mut fn_end = offset;
            while offset < bytes.len() {
                let bl_start = offset;
                let bl_end = bytes[offset..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(bytes.len(), |rel| offset + rel);
                offset = (bl_end + 1).min(bytes.len());
                fn_end = offset;
                let body_line = llvm_ir[bl_start..bl_end].strip_suffix('\r').unwrap_or(&llvm_ir[bl_start..bl_end]);
                if body_line == "}" {
                    closed = true;
                    break;
                }
            }
            if !closed {
                return Err(CodegenError::new(format!("unterminated LLVM function `{name}`")));
            }
            let is_internal = has_linkage(line, "internal") || has_linkage(line, "private");
            functions.push(IrFn {
                name,
                header: line,
                is_internal,
                text: &llvm_ir[line_start..fn_end],
                refs: BTreeSet::new(),
            });
        } else if line.starts_with("declare ") {
            let Some(name) = first_symbol(line) else {
                return Ok(None);
            };
            declares.push(IrDecl { name, line });
        } else if line.starts_with('@') {
            let Some((name, rhs)) = split_global_def(line) else {
                return Ok(None);
            };
            if find_outside_strings(rhs, " comdat").is_some()
                || find_outside_strings(rhs, " section \"").is_some()
            {
                return Ok(None);
            }
            let is_duplicable_const =
                find_outside_strings(rhs, "private unnamed_addr constant ") == Some(0);
            let is_internal = find_outside_strings(rhs, "internal ") == Some(0)
                || find_outside_strings(rhs, "private ") == Some(0);
            globals.push(IrGlobal {
                name,
                line,
                rhs,
                is_duplicable_const,
                is_internal,
            });
        } else if line.starts_with('!') || line.starts_with("attributes ") {
            trailer_lines.push(line);
        } else if line.starts_with(';')
            || line.starts_with("source_filename ")
            || line.starts_with("target ")
            || line.starts_with('%')
        {
            header_lines.push(line);
        } else {
            return Ok(None);
        }
    }

    if functions.is_empty() {
        return Ok(None);
    }

    for func in &mut functions {
        scan_refs(func.text, &mut func.refs);
        func.refs.remove(func.name);
    }

    let mut global_index: BTreeMap<&str, usize> = BTreeMap::new();
    let mut global_refs: Vec<BTreeSet<&str>> = Vec::with_capacity(globals.len());
    for (gi, g) in globals.iter().enumerate() {
        global_index.insert(g.name, gi);
        let mut refs = BTreeSet::new();
        scan_refs(g.rhs, &mut refs);
        global_refs.push(refs);
    }

    let unit_of_fn = assign_functions_to_units(&functions, count);
    let mut def_unit: BTreeMap<&str, usize> = BTreeMap::new();
    for (fi, f) in functions.iter().enumerate() {
        def_unit.insert(f.name, unit_of_fn[fi]);
    }

    // Propagate references within each unit, assigning non-duplicable globals a single owner.
    let mut unit_refs: Vec<BTreeSet<&str>> = vec![BTreeSet::new(); count];
    for (fi, f) in functions.iter().enumerate() {
        unit_refs[unit_of_fn[fi]].extend(f.refs.iter().copied());
    }

    let mut global_owner: Vec<Option<usize>> = vec![None; globals.len()];
    let mut global_shared: Vec<bool> = vec![false; globals.len()];
    let mut unit_consts: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); count];
    let mut changed = true;
    while changed {
        changed = false;
        for u in 0..count {
            let snapshot: Vec<&str> = unit_refs[u].iter().copied().collect();
            for sym in snapshot {
                let Some(&gi) = global_index.get(sym) else {
                    continue;
                };
                if globals[gi].is_duplicable_const {
                    if unit_consts[u].insert(gi) {
                        for &r in &global_refs[gi] {
                            changed |= unit_refs[u].insert(r);
                        }
                    }
                    continue;
                }
                match global_owner[gi] {
                    None => {
                        global_owner[gi] = Some(u);
                        for &r in &global_refs[gi] {
                            changed |= unit_refs[u].insert(r);
                        }
                    }
                    Some(owner) if owner != u => {
                        global_shared[gi] = true;
                    }
                    Some(_) => {}
                }
            }
        }
    }
    // Retain unreferenced externally visible globals in unit 0 so exports stay intact.
    for (gi, g) in globals.iter().enumerate() {
        if !g.is_internal && !g.is_duplicable_const && global_owner[gi].is_none() {
            global_owner[gi] = Some(0);
            for &r in &global_refs[gi] {
                unit_refs[0].insert(r);
            }
        }
    }

    let mut fn_cross_unit = vec![false; functions.len()];
    for (fi, f) in functions.iter().enumerate() {
        let owner = unit_of_fn[fi];
        fn_cross_unit[fi] = (0..count).any(|u| u != owner && unit_refs[u].contains(f.name));
    }

    // Internal/private IR symbols do not belong to the C/libc linker namespace.
    // Mangle them before promoting linkage so user names like `send` or `read`
    // cannot hijack libc or runtime symbols across codegen units.
    let mut taken: BTreeSet<String> = globals
        .iter()
        .map(|g| unquote_symbol(g.name).to_owned())
        .chain(declares.iter().map(|d| unquote_symbol(d.name).to_owned()))
        .chain(functions.iter().map(|f| unquote_symbol(f.name).to_owned()))
        .collect();
    let mut renames: BTreeMap<&str, String> = BTreeMap::new();
    for (fi, f) in functions.iter().enumerate() {
        if fn_cross_unit[fi] && f.is_internal {
            renames.insert(f.name, allocate_promoted_name(f.name, &mut taken));
        }
    }
    for (gi, g) in globals.iter().enumerate() {
        if global_shared[gi] && g.is_internal {
            renames.insert(g.name, allocate_promoted_name(g.name, &mut taken));
        }
    }

    let mut unit_fns: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (fi, &u) in unit_of_fn.iter().enumerate() {
        unit_fns[u].push(fi);
    }

    let mut units = Vec::with_capacity(count);
    for u in 0..count {
        let owns_global = (0..globals.len()).any(|gi| global_owner[gi] == Some(u));
        if unit_fns[u].is_empty() && !owns_global {
            continue;
        }
        let mut out = String::new();
        for line in &header_lines {
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
        for (gi, g) in globals.iter().enumerate() {
            if g.is_duplicable_const {
                if unit_consts[u].contains(&gi) {
                    out.push_str(&rewrite_symbols(g.line, &renames));
                    out.push('\n');
                }
                continue;
            }
            if global_owner[gi] == Some(u) {
                let def = if global_shared[gi] && g.is_internal {
                    promote_global_def(g.line, is_windows)
                } else {
                    g.line.to_owned()
                };
                out.push_str(&rewrite_symbols(&def, &renames));
                out.push('\n');
            } else if unit_refs[u].contains(g.name) {
                let Some(ext) = global_to_extern(g.line, g.is_internal, is_windows) else {
                    return Ok(None);
                };
                out.push_str(&rewrite_symbols(&ext, &renames));
                out.push('\n');
            }
        }
        for decl in &declares {
            if unit_refs[u].contains(decl.name) {
                out.push_str(&rewrite_symbols(decl.line, &renames));
                out.push('\n');
            }
        }
        for (fi, f) in functions.iter().enumerate() {
            if unit_of_fn[fi] != u && unit_refs[u].contains(f.name) {
                let decl = define_to_declare(f.header, f.is_internal, is_windows);
                out.push_str(&rewrite_symbols(&decl, &renames));
                out.push('\n');
            }
        }
        out.push('\n');
        for &fi in &unit_fns[u] {
            let f = &functions[fi];
            if fn_cross_unit[fi] && f.is_internal {
                let promoted = promote_define_header(f.header, is_windows);
                out.push_str(&rewrite_symbols(&promoted, &renames));
                out.push('\n');
                if let Some(rest) = f.text.split_once('\n').map(|(_, r)| r) {
                    out.push_str(&rewrite_symbols(rest, &renames));
                    if !rest.ends_with('\n') {
                        out.push('\n');
                    }
                }
            } else {
                out.push_str(&rewrite_symbols(f.text, &renames));
                if !f.text.ends_with('\n') {
                    out.push('\n');
                }
            }
            out.push('\n');
        }
        for line in &trailer_lines {
            out.push_str(&rewrite_symbols(line, &renames));
            out.push('\n');
        }
        units.push(out);
    }

    let owned_renames = renames
        .into_iter()
        .map(|(orig, mangled)| (unquote_symbol(orig).to_owned(), unquote_symbol(&mangled).to_owned()))
        .collect();
    Ok(Some(PartitionedIr {
        units,
        renames: owned_renames,
    }))
}

fn has_debug_cu(llvm_ir: &str) -> bool {
    llvm_ir.lines().any(|line| line.starts_with("!llvm.dbg.cu = "))
}

fn find_outside_strings_pos(text: &str, needle: &str, last: bool) -> Option<usize> {
    let bytes = text.as_bytes();
    let nbytes = needle.as_bytes();
    if nbytes.is_empty() || bytes.len() < nbytes.len() {
        return None;
    }
    let mut found = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b';' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(nbytes) {
            if !last {
                return Some(i);
            }
            found = Some(i);
        }
        if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            i += 1;
            continue;
        }
        i += 1;
    }
    found
}

fn find_outside_strings(text: &str, needle: &str) -> Option<usize> {
    find_outside_strings_pos(text, needle, false)
}

fn rfind_outside_strings(text: &str, needle: &str) -> Option<usize> {
    find_outside_strings_pos(text, needle, true)
}

fn split_global_def(line: &str) -> Option<(&str, &str)> {
    let name = first_symbol(line)?;
    let name_end = line.find('@')? + 1 + name.len();
    let rhs = line[name_end..].strip_prefix(" = ")?;
    Some((name, rhs))
}

fn has_unsupported_construct(llvm_ir: &str) -> bool {
    llvm_ir.lines().any(|line| {
        line.starts_with("!llvm.dbg.cu = ")
            || line.starts_with("module asm ")
            || ((line.starts_with("define ") || line.starts_with("declare "))
                && (find_outside_strings(line, " comdat").is_some()
                    || find_outside_strings(line, " section \"").is_some()))
            || (line.starts_with('@')
                && split_global_def(line).is_some_and(|(_, rhs)| {
                    find_outside_strings(rhs, "alias ") == Some(0)
                        || find_outside_strings(rhs, "ifunc ") == Some(0)
                        || find_outside_strings(rhs, " comdat").is_some()
                        || find_outside_strings(rhs, " section \"").is_some()
                        || find_outside_strings(rhs, " alias ").is_some()
                        || find_outside_strings(rhs, " ifunc ").is_some()
                }))
    })
}

fn has_linkage(header: &str, linkage: &str) -> bool {
    let needle = format!(" {linkage} ");
    header.split('@').next().is_some_and(|prefix| prefix.contains(&needle))
}

fn package_prefix(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("__pkg_")?;
    let end = rest.find("__")?;
    Some(&name[..6 + end])
}

fn fnv1a_64(s: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn assign_functions_to_units(functions: &[IrFn<'_>], count: usize) -> Vec<usize> {
    let mut packages: Vec<&str> = functions
        .iter()
        .filter_map(|f| package_prefix(f.name))
        .collect();
    packages.sort_unstable();
    packages.dedup();
    if packages.len() >= 2 {
        let pkg_unit: BTreeMap<&str, usize> = packages
            .into_iter()
            .enumerate()
            .map(|(i, p)| (p, i % count))
            .collect();
        return functions
            .iter()
            .map(|f| {
                package_prefix(f.name)
                    .and_then(|p| pkg_unit.get(p).copied())
                    .unwrap_or_else(|| (fnv1a_64(f.name) as usize) % count)
            })
            .collect();
    }
    functions
        .iter()
        .map(|f| (fnv1a_64(f.name) as usize) % count)
        .collect()
}

fn first_symbol(line: &str) -> Option<&str> {
    let start = line.find('@')? + 1;
    let bytes = line.as_bytes();
    if *bytes.get(start)? == b'"' {
        let end = start + 1 + line[start + 1..].find('"')? + 1;
        return Some(&line[start..end]);
    }
    let len = bytes[start..]
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'-'))
        .count();
    (len > 0).then_some(&line[start..start + len])
}

fn scan_symbol_spans(text: &str, mut visit: impl FnMut(usize, usize)) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b';' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                i += 1;
            }
            b'@' => {
                let start = i + 1;
                if start < bytes.len() && bytes[start] == b'"' {
                    let mut end = start + 1;
                    while end < bytes.len() && bytes[end] != b'"' {
                        end += 1;
                    }
                    if end < bytes.len() {
                        visit(start, end + 1);
                        i = end + 1;
                    } else {
                        break;
                    }
                } else {
                    let mut end = start;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric()
                            || matches!(bytes[end], b'_' | b'.' | b'$' | b'-'))
                    {
                        end += 1;
                    }
                    if end > start {
                        visit(start, end);
                    }
                    i = end;
                }
            }
            _ => i += 1,
        }
    }
}

fn scan_refs<'a>(text: &'a str, out: &mut BTreeSet<&'a str>) {
    scan_symbol_spans(text, |start, end| {
        out.insert(&text[start..end]);
    });
}

fn rewrite_symbols<'a>(
    text: &'a str,
    renames: &BTreeMap<&str, String>,
) -> std::borrow::Cow<'a, str> {
    if renames.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out: Option<String> = None;
    let mut copied = 0usize;
    scan_symbol_spans(text, |start, end| {
        let Some(new_name) = renames.get(&text[start..end]) else {
            return;
        };
        let buf = out.get_or_insert_with(|| String::with_capacity(text.len() + 32));
        buf.push_str(&text[copied..start]);
        buf.push_str(new_name);
        copied = end;
    });
    match out {
        None => std::borrow::Cow::Borrowed(text),
        Some(mut buf) => {
            buf.push_str(&text[copied..]);
            std::borrow::Cow::Owned(buf)
        }
    }
}

fn unquote_symbol(name: &str) -> &str {
    name.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(name)
}

fn allocate_promoted_name(name: &str, taken: &mut BTreeSet<String>) -> String {
    let (quote, raw) = match name.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        Some(inner) => ("\"", inner),
        None => ("", name),
    };
    let mut mangled = format!("__slime_cgu_{raw}");
    let mut suffix = 1usize;
    while !taken.insert(mangled.clone()) {
        mangled = format!("__slime_cgu_{suffix}_{raw}");
        suffix += 1;
    }
    format!("{quote}{mangled}{quote}")
}

fn replace_linkage_in_prefix(line: &str, range: std::ops::Range<usize>, old: &str, new: &str) -> Option<String> {
    let needle = format!(" {old} ");
    let rel = range.start + line.get(range.clone())?.find(&needle)?;
    let mut out = String::with_capacity(line.len() + new.len());
    out.push_str(&line[..rel + 1]);
    if !new.is_empty() {
        out.push_str(new);
        out.push(' ');
    }
    out.push_str(&line[rel + needle.len()..]);
    Some(out)
}

fn promote_define_header(header: &str, is_windows: bool) -> String {
    let vis = if is_windows { "" } else { "hidden" };
    let end = header.find('@').unwrap_or(header.len());
    replace_linkage_in_prefix(header, 0..end, "internal", vis)
        .or_else(|| replace_linkage_in_prefix(header, 0..end, "private", vis))
        .unwrap_or_else(|| header.to_owned())
}

fn define_to_declare(header: &str, promote_hidden: bool, is_windows: bool) -> String {
    let promoted = if promote_hidden {
        promote_define_header(header, is_windows)
    } else {
        header.to_owned()
    };
    let rest = promoted.strip_prefix("define ").unwrap_or(&promoted);
    let mut depth = 0i32;
    let mut close_idx = None;
    let mut after_at = false;
    let mut in_quote = false;
    for (i, ch) in rest.char_indices() {
        if in_quote {
            if ch == '"' {
                in_quote = false;
            }
            continue;
        }
        match ch {
            '"' => in_quote = true,
            ';' => break,
            '@' => after_at = true,
            '(' if after_at => depth += 1,
            ')' if after_at => {
                depth -= 1;
                if depth == 0 {
                    close_idx = Some(i + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let sig = close_idx.map_or_else(|| rest.trim_end_matches('{').trim_end(), |end| &rest[..end]);
    format!("declare {sig}")
}

fn promote_global_def(line: &str, is_windows: bool) -> String {
    let vis = if is_windows { "" } else { "hidden" };
    let Some((_, rhs)) = split_global_def(line) else {
        return line.to_owned();
    };
    let start = line.len() - rhs.len() - 1; // include the space after `=`
    let kind_pos = find_outside_strings(rhs, "global ")
        .or_else(|| find_outside_strings(rhs, "constant "))
        .unwrap_or(rhs.len());
    let end = (line.len() - rhs.len()) + kind_pos;
    replace_linkage_in_prefix(line, start..end, "internal", vis)
        .or_else(|| replace_linkage_in_prefix(line, start..end, "private", vis))
        .unwrap_or_else(|| line.to_owned())
}

fn global_to_extern(line: &str, promote_hidden: bool, is_windows: bool) -> Option<String> {
    let (name, rhs) = split_global_def(line)?;
    let lhs_end = line.find('@')? + 1 + name.len();
    let lhs = &line[..lhs_end];
    let (prefix, kind, after_kind) = match (
        find_outside_strings(rhs, "global "),
        find_outside_strings(rhs, "constant "),
    ) {
        (Some(gp), Some(cp)) if gp < cp => (&rhs[..gp], "global", &rhs[gp + "global ".len()..]),
        (Some(gp), None) => (&rhs[..gp], "global", &rhs[gp + "global ".len()..]),
        (_, Some(cp)) => (&rhs[..cp], "constant", &rhs[cp + "constant ".len()..]),
        (None, None) => return None,
    };
    let after_kind = after_kind.trim_start();
    let ty_end = parse_llvm_type_len(after_kind)?;
    let ty = &after_kind[..ty_end];
    let align = rfind_outside_strings(after_kind, ", align ").map_or("", |pos| {
        after_kind[pos..]
            .split(';')
            .next()
            .unwrap_or("")
            .trim_end()
    });
    let vis = if promote_hidden && !is_windows {
        " hidden"
    } else {
        ""
    };
    let tl = if prefix.contains("thread_local") {
        let start = prefix.find("thread_local")?;
        let rest = &prefix[start..];
        let end = if rest.starts_with("thread_local(") {
            rest.find(')')? + 1
        } else {
            "thread_local".len()
        };
        format!(" {}", &rest[..end])
    } else {
        String::new()
    };
    let addrspace = prefix.find("addrspace(").and_then(|start| {
        let rest = &prefix[start..];
        rest.find(')').map(|end| format!(" {}", &rest[..end + 1]))
    }).unwrap_or_default();
    Some(format!("{lhs} = external{vis}{tl}{addrspace} {kind} {ty}{align}"))
}

fn parse_llvm_type_len(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut i = 0usize;
    let mut depth = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            b'[' | b'{' | b'<' | b'(' => depth += 1,
            b']' | b'}' | b'>' | b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            b' ' | b',' if depth == 0 => return (i > 0).then_some(i),
            _ => {}
        }
        i += 1;
    }
    (depth == 0 && i > 0).then_some(i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    #[test]
    fn auto_units_keeps_tiny_modules_single_unit_and_splits_large_ones() {
        let tiny = "define i32 @main() {\n  ret i32 0\n}\n";
        assert_eq!(auto_codegen_units(tiny, 8), 1);

        let mut big = String::new();
        for i in 0..32 {
            let _ = writeln!(big, "define internal i32 @f{i}() {{\n{}\n  ret i32 {i}\n}}", "  ; padding line for realistic module size\n".repeat(1000));
        }
        assert!(big.len() > AUTO_MIN_IR_BYTES);
        assert_eq!(auto_codegen_units(&big, 8), 8);
        assert_eq!(auto_codegen_units(&big, 1), 1);
        big.push_str("!llvm.dbg.cu = !{!0}\n");
        assert_eq!(auto_codegen_units(&big, 8), 1);
    }

    #[test]
    fn partition_promotes_cross_unit_internals_and_keeps_unrelated_units_stable() {
        let make_ir = |body_val: i32| {
            let mut ir = String::from(
                "source_filename = \"test\"\n\
                 target triple = \"x86_64-pc-linux-gnu\"\n\
                 @__slime_seq = internal global i64 1, align 8\n",
            );
            for m in 0..4 {
                let val = if m == 0 { body_val } else { m };
                let _ = write!(
                    ir,
                    "@.s{m} = private unnamed_addr constant [2 x i8] c\"x\\00\"\n\
                     define internal i64 @__pkg_m{m}__f(i64 %x) nounwind #0 {{\n\
                       %p = load i64, ptr @__slime_seq\n\
                       %q = add i64 %p, %x\n\
                       %r = add i64 %q, {val}\n\
                       ret i64 %r\n\
                     }}\n"
                );
            }
            ir.push_str(
                "define i32 @main() #0 {\n\
                   %a = call i64 @__pkg_m0__f(i64 1)\n\
                   %b = call i64 @__pkg_m1__f(i64 %a)\n\
                   %c = call i64 @__pkg_m2__f(i64 %b)\n\
                   %d = call i64 @__pkg_m3__f(i64 %c)\n\
                   %e = trunc i64 %d to i32\n\
                   ret i32 %e\n\
                 }\n\
                 attributes #0 = { \"target-cpu\"=\"x86-64\" }\n",
            );
            ir
        };
        let u1 = partition_module_ir(&make_ir(10), 4, false)
            .expect("ok")
            .expect("partitioned");
        let u2 = partition_module_ir(&make_ir(99), 4, false)
            .expect("ok")
            .expect("partitioned");
        assert_eq!(u1.len(), 4);
        assert_eq!(u2.len(), 4);
        let changed = (0..4).filter(|&i| u1[i] != u2[i]).count();
        assert_eq!(changed, 1, "editing one package must change exactly 1 unit");
        assert!(u1.iter().any(|u| u.contains("@__slime_cgu___slime_seq = hidden global i64 1, align 8")));
        assert!(u1.iter().any(|u| u.contains("@__slime_cgu___slime_seq = external hidden global i64, align 8")));
        assert!(u1.iter().any(|u| u.contains("declare hidden i64 @__slime_cgu___pkg_m")));
        assert_eq!(
            u1.iter().map(|u| u.matches("declare hidden i64 @__slime_cgu___pkg_m").count()).sum::<usize>(),
            3,
            "the 3 packages outside main's unit must have hidden cross-unit declares"
        );
    }

    #[test]
    fn partition_mangles_promoted_internal_names_without_touching_externs_or_literals() {
        let ir = "\
source_filename = \"svc\"\n\
target triple = \"x86_64-pc-linux-gnu\"\n\
@errno = internal global i32 0, align 4\n\
@.note = private unnamed_addr constant [7 x i8] c\"@send\\00\", align 1\n\
declare i64 @recv(i32, ptr, i64, i32)\n\
define internal void @send(ptr %p) nounwind #0 {\n\
  ; keep @send comment untouched\n\
  store i32 1, ptr @errno\n\
  %n = call i64 @recv(i32 0, ptr %p, i64 1, i32 0)\n\
  ret void\n\
}\n\
define internal void @\"close\"() nounwind #0 {\n\
  %e = load i32, ptr @errno\n\
  ret void\n\
}\n\
define internal void @send_reply() nounwind #0 {\n\
  ret void\n\
}\n\
define internal void @__slime_cgu_send() nounwind #0 {\n\
  ret void\n\
}\n\
define i32 @main() nounwind #0 {\n\
  %g = load i32, ptr @errno\n\
  call void @send(ptr @.note)\n\
  call void @\"close\"()\n\
  call void @send_reply()\n\
  call void @__slime_cgu_send()\n\
  ret i32 %g\n\
}\n\
attributes #0 = { \"target-cpu\"=\"x86-64\" }\n";
        for is_windows in [false, true] {
            let units = partition_module_ir(ir, 4, is_windows)
                .expect("ok")
                .expect("partitioned");
            let joined = units.join("\n");
            let vis = if is_windows { "" } else { "hidden " };
            assert!(!joined.contains(&format!("define {vis}void @send(")), "{joined}");
            assert!(!joined.contains(&format!("declare {vis}void @send(")), "{joined}");
            assert!(!joined.contains(&format!("define {vis}void @\"close\"(")), "{joined}");
            assert!(!joined.contains(&format!("@errno = {vis}global")), "{joined}");
            assert!(joined.contains("declare i64 @recv(i32, ptr, i64, i32)"), "{joined}");
            assert!(joined.contains("c\"@send\\00\""), "{joined}");
            assert!(joined.contains("; keep @send comment untouched"), "{joined}");
            assert!(joined.contains("@__slime_cgu_1_send("), "{joined}");
            assert!(joined.contains("@\"__slime_cgu_close\"("), "{joined}");
            assert!(joined.contains("@__slime_cgu_errno"), "{joined}");
            // Same-unit `@send_reply` stays internal and is not partially rewritten by `@send`.
            assert!(joined.contains("define internal void @send_reply()"), "{joined}");
            assert!(joined.contains("call void @send_reply()"), "{joined}");
            // Existing user symbol `@__slime_cgu_send` must not collide with promoted `@send`.
            assert!(joined.contains("@__slime_cgu___slime_cgu_send("), "{joined}");
        }
    }

    #[test]
    fn quoted_and_unquoted_promoted_names_share_collision_set_and_rewrite_trailers_and_decls() {
        let ir = "\
target triple = \"x86_64-unknown-linux-gnu\"

declare void @ext_fn() personality ptr @send

define internal void @\"1_send\"() {
  ret void
}

define internal void @send() {
  ret void
}

define internal void @__slime_cgu_send() {
  ret void
}

define void @main() {
  call void @ext_fn()
  call void @\"1_send\"()
  call void @send()
  call void @__slime_cgu_send()
  ret void
}

!0 = !{ptr @send}
";
        let units = partition_module_ir(ir, 4, false)
            .expect("partition")
            .expect("units");
        let joined = units.join("\n");
        let def_names: BTreeSet<&str> = joined
            .lines()
            .filter_map(|line| {
                let rest = line.strip_prefix("define ")?;
                let after_at = rest.split_once('@')?.1;
                let end = after_at.find('(')?;
                Some(unquote_symbol(&after_at[..end]))
            })
            .collect();
        assert_eq!(def_names.len(), 4, "colliding defs in:\n{joined}");
        assert!(def_names.contains("main"));
        assert!(!joined.contains("!0 = !{ptr @send}"), "{joined}");
        assert!(joined.contains("!0 = !{ptr @__slime_cgu_"), "{joined}");
        assert!(!joined.contains("personality ptr @send"), "{joined}");
        assert!(joined.contains("personality ptr @__slime_cgu_"), "{joined}");
    }
}
