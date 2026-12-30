//! Digest HIR lowering for every `.slime` file in the repository for H12's proof.
//!
//! This is an independent pre/post refactor comparison tool. Every field of
//! `HirModule` is serialized deterministically (hash map entries sorted) so
//! running it before and after moving name resolution must be byte-identical.

#![allow(clippy::unwrap_used, missing_docs)]

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fmt::Debug;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use slime_diagnostics::FileId;
use slime_hir::{lower_module_for_target, HirModule, ModuleId, PointerWidth};
use slime_syntax::{parse_with_edition, Edition};

fn hash_value<T: Debug + ?Sized>(hasher: &mut DefaultHasher, value: &T) {
    format!("{value:?}").hash(hasher);
}

fn sorted_entries<K: Debug, V: Debug>(map: &HashMap<K, V>) -> Vec<String> {
    let mut entries: Vec<String> = map
        .iter()
        .map(|(key, value)| format!("{key:?} => {value:?}"))
        .collect();
    entries.sort();
    entries
}

fn hir_digest(hir: &HirModule) -> u64 {
    let mut h = DefaultHasher::new();
    hash_value(&mut h, &hir.std_module);
    hash_value(&mut h, &hir.edition);
    let mut roots: Vec<String> = hir
        .source_roots
        .iter()
        .map(|(k, v)| format!("{k:?} => {v:?}"))
        .collect();
    roots.sort();
    hash_value(&mut h, &roots);
    let mut editions: Vec<String> = hir
        .source_editions
        .iter()
        .map(|(k, v)| format!("{k:?} => {v:?}"))
        .collect();
    editions.sort();
    hash_value(&mut h, &editions);
    hash_value(&mut h, &hir.has_shader_operations);
    hash_value(&mut h, &hir.has_secrets);
    hash_value(&mut h, &hir.id);
    hash_value(&mut h, &hir.attrs);
    hash_value(&mut h, &hir.items);
    hash_value(&mut h, &hir.defs);
    hash_value(&mut h, &sorted_entries(&hir.symbols));
    hash_value(&mut h, &hir.imports);
    hash_value(&mut h, &sorted_entries(&hir.structs));
    hash_value(&mut h, &sorted_entries(&hir.enums));
    hash_value(&mut h, &sorted_entries(&hir.fns));
    hash_value(&mut h, &sorted_entries(&hir.traits));
    hash_value(&mut h, &hir.impls);
    hash_value(&mut h, &sorted_entries(&hir.capabilities));
    hash_value(&mut h, &sorted_entries(&hir.type_aliases));
    hash_value(&mut h, &sorted_entries(&hir.consts));
    hash_value(&mut h, &hir.constant_scopes);
    hash_value(&mut h, &hir.tests);
    hash_value(&mut h, &sorted_entries(&hir.inherent_methods));
    hash_value(&mut h, &sorted_entries(&hir.builtin_inherent_methods));
    hash_value(&mut h, &sorted_entries(&hir.trait_impl_methods));
    hash_value(&mut h, &sorted_entries(&hir.all_trait_impl_methods));
    hash_value(&mut h, &sorted_entries(&hir.trait_impls_by_pair));
    hash_value(&mut h, &hir.duplicate_inherent_methods);
    hash_value(&mut h, &hir.locals);
    hash_value(&mut h, &sorted_entries(&hir.array_const_params));
    hash_value(&mut h, &sorted_entries(&hir.array_const_exprs));
    hash_value(&mut h, &sorted_entries(&hir.const_generic_args));
    hash_value(&mut h, &hir.diagnostics.as_slice());
    h.finish()
}

fn collect_slime_files(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if path.is_dir() {
            if matches!(name, ".git" | "target" | "node_modules") {
                continue;
            }
            collect_slime_files(&path, root, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("slime") {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let mut files = Vec::new();
    collect_slime_files(&root, &root, &mut files);
    files.sort();

    for rel in &files {
        let full = root.join(rel);
        let rel_display = rel.to_string_lossy().replace('\\', "/");
        let Ok(src) = fs::read_to_string(&full) else {
            println!("file\t{rel_display}\tREAD_ERROR");
            continue;
        };
        let mut row = format!("file\t{rel_display}");
        for (label, edition) in [("v04", Edition::V04), ("v05", Edition::V05)] {
            let parsed = parse_with_edition(FileId(0), &src, edition);
            for (width_label, width) in [("w32", PointerWidth::W32), ("w64", PointerWidth::W64)] {
                let hir = lower_module_for_target(ModuleId(0), &parsed.module, width);
                let digest = hir_digest(&hir);
                let diags = format!("{:?}", hir.diagnostics.as_slice());
                let mut diag_hasher = DefaultHasher::new();
                diags.hash(&mut diag_hasher);
                row.push_str(&format!(
                    "\t{label}_{width_label}\t{clean}\t{digest:016x}\t{diag_hash:016x}",
                    clean = parsed.diagnostics.is_empty() && hir.diagnostics.is_empty(),
                    diag_hash = diag_hasher.finish(),
                ));
            }
        }
        println!("{row}");
    }
}
