//! Deterministic, package-aware LLVM IR partitioner for parallel native codegen
//! and per-unit incremental object caching without requiring `llvm-split`.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::emit::CodegenError;

/// Minimum IR size and function count before `--codegen-units auto` splits a module.
const AUTO_MIN_IR_BYTES: usize = 256 * 1024;
const AUTO_MIN_FUNCTIONS: usize = 16;
const AUTO_BYTES_PER_UNIT: usize = 128 * 1024;

/// Choose the codegen-unit count for `--codegen-units auto` (and the default build mode).
/// Tiny programs (such as `hello`) stay single-unit so binary size and cold latency never grow.
pub fn auto_codegen_units(llvm_ir: &str, max_units: usize) -> usize {
    if max_units <= 1 || llvm_ir.len() < AUTO_MIN_IR_BYTES || llvm_ir.contains("!llvm.dbg.cu = ") {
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
    text: String,
    refs: BTreeSet<&'a str>,
}

/// Partition emitted LLVM IR into up to `count` standalone translation units.
/// Returns `Ok(None)` when the IR contains constructs that require a single unit
/// or external `llvm-split` (debug info, inline module asm, aliases, sections, comdats).
pub fn partition_module_ir(
    llvm_ir: &str,
    count: usize,
    is_windows: bool,
) -> Result<Option<Vec<String>>, CodegenError> {
    if count <= 1 || has_unsupported_construct(llvm_ir) {
        return Ok(None);
    }

    let mut header_lines = Vec::new();
    let mut trailer_lines = Vec::new();
    let mut globals: Vec<IrGlobal<'_>> = Vec::new();
    let mut declares: Vec<IrDecl<'_>> = Vec::new();
    let mut functions: Vec<IrFn<'_>> = Vec::new();

    let mut lines = llvm_ir.lines();
    while let Some(line) = lines.next() {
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
            let mut text = String::with_capacity(256);
            text.push_str(line);
            text.push('\n');
            let mut closed = false;
            for body_line in lines.by_ref() {
                text.push_str(body_line);
                text.push('\n');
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
                text,
                refs: BTreeSet::new(),
            });
        } else if line.starts_with("declare ") {
            let Some(name) = first_symbol(line) else {
                return Ok(None);
            };
            declares.push(IrDecl { name, line });
        } else if line.starts_with('@') {
            let Some(name) = first_symbol(line) else {
                return Ok(None);
            };
            if line.contains(" comdat") || line.contains(" section \"") {
                return Ok(None);
            }
            let is_duplicable_const = line.contains("= private unnamed_addr constant ");
            let is_internal = line.contains("= internal ") || line.contains("= private ");
            globals.push(IrGlobal {
                name,
                line,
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

    // Collect references against slices backed by `llvm_ir` (not the owned copy).
    let mut cursor = 0usize;
    for func in &mut functions {
        let pos = llvm_ir[cursor..]
            .find(func.header)
            .map(|rel| cursor + rel)
            .ok_or_else(|| CodegenError::new(format!("failed to locate `{}` in IR", func.name)))?;
        let end = pos + func.text.len().min(llvm_ir.len() - pos);
        scan_refs(&llvm_ir[pos..end], &mut func.refs);
        func.refs.remove(func.name);
        cursor = end;
    }

    let mut global_index: BTreeMap<&str, usize> = BTreeMap::new();
    let mut global_refs: Vec<BTreeSet<&str>> = Vec::with_capacity(globals.len());
    for (gi, g) in globals.iter().enumerate() {
        global_index.insert(g.name, gi);
        let mut refs = BTreeSet::new();
        if let Some((_, rhs)) = g.line.split_once(" = ") {
            scan_refs(rhs, &mut refs);
        }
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
                    out.push_str(g.line);
                    out.push('\n');
                }
                continue;
            }
            if global_owner[gi] == Some(u) {
                if global_shared[gi] && g.is_internal {
                    out.push_str(&promote_global_def(g.line, is_windows));
                } else {
                    out.push_str(g.line);
                }
                out.push('\n');
            } else if unit_refs[u].contains(g.name) {
                let Some(ext) = global_to_extern(g.line, g.is_internal, is_windows) else {
                    return Ok(None);
                };
                out.push_str(&ext);
                out.push('\n');
            }
        }
        for decl in &declares {
            if unit_refs[u].contains(decl.name) {
                out.push_str(decl.line);
                out.push('\n');
            }
        }
        for (fi, f) in functions.iter().enumerate() {
            if unit_of_fn[fi] != u && unit_refs[u].contains(f.name) {
                let decl = define_to_declare(f.header, f.is_internal, is_windows);
                out.push_str(&decl);
                out.push('\n');
            }
        }
        out.push('\n');
        for &fi in &unit_fns[u] {
            let f = &functions[fi];
            if fn_cross_unit[fi] && f.is_internal {
                let promoted = promote_define_header(f.header, is_windows);
                out.push_str(&promoted);
                out.push('\n');
                if let Some(rest) = f.text.split_once('\n').map(|(_, r)| r) {
                    out.push_str(rest);
                }
            } else {
                out.push_str(&f.text);
            }
            out.push('\n');
        }
        for line in &trailer_lines {
            let _ = writeln!(out, "{line}");
        }
        units.push(out);
    }

    Ok(Some(units))
}

fn has_unsupported_construct(llvm_ir: &str) -> bool {
    llvm_ir.contains("!llvm.dbg.cu = ")
        || llvm_ir.contains("\nmodule asm ")
        || llvm_ir.contains(" = alias ")
        || llvm_ir.contains(" = ifunc ")
        || llvm_ir.contains(" comdat")
        || llvm_ir.contains(" section \"")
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

fn scan_refs<'a>(text: &'a str, out: &mut BTreeSet<&'a str>) {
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
                        out.insert(&text[start..end + 1]);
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
                        out.insert(&text[start..end]);
                    }
                    i = end;
                }
            }
            _ => i += 1,
        }
    }
}

fn replace_linkage(line: &str, old: &str, new: &str) -> Option<String> {
    let needle = format!(" {old} ");
    let rel = line.find(&needle)?;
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
    replace_linkage(header, "internal", vis)
        .or_else(|| replace_linkage(header, "private", vis))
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
    for (i, ch) in rest.char_indices() {
        if ch == '@' {
            after_at = true;
        } else if after_at && ch == '(' {
            depth += 1;
        } else if after_at && ch == ')' {
            depth -= 1;
            if depth == 0 {
                close_idx = Some(i + 1);
                break;
            }
        }
    }
    let sig = close_idx.map_or_else(|| rest.trim_end_matches('{').trim_end(), |end| &rest[..end]);
    format!("declare {sig}")
}

fn promote_global_def(line: &str, is_windows: bool) -> String {
    let vis = if is_windows { "" } else { "hidden" };
    replace_linkage(line, "internal", vis)
        .or_else(|| replace_linkage(line, "private", vis))
        .unwrap_or_else(|| line.to_owned())
}

fn global_to_extern(line: &str, promote_hidden: bool, is_windows: bool) -> Option<String> {
    let (lhs, rhs) = line.split_once(" = ")?;
    let (prefix, kind, after_kind) = if let Some((p, r)) = rhs.split_once("global ") {
        (p, "global", r)
    } else if let Some((p, r)) = rhs.split_once("constant ") {
        (p, "constant", r)
    } else {
        return None;
    };
    let after_kind = after_kind.trim_start();
    let ty_end = parse_llvm_type_len(after_kind)?;
    let ty = &after_kind[..ty_end];
    let align = after_kind
        .rfind(", align ")
        .map_or("", |pos| &after_kind[pos..]);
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
        assert!(u1.iter().any(|u| u.contains("@__slime_seq = hidden global i64 1, align 8")));
        assert!(u1.iter().any(|u| u.contains("@__slime_seq = external hidden global i64, align 8")));
        assert!(u1.iter().any(|u| u.contains("declare hidden i64 @__pkg_m")));
        assert_eq!(
            u1.iter().map(|u| u.matches("declare hidden i64 @__pkg_m").count()).sum::<usize>(),
            3,
            "the 3 packages outside main's unit must have hidden cross-unit declares"
        );
    }
}
