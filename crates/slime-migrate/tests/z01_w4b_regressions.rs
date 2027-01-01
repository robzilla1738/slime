//! Regression and soundness tests for Wave 4B `Z01` improvements.

use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn unique_tmp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime-z01-w4b-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn bool_context_not_eliminates_ambiguous_not_soundly_and_preserves_non_bool_flags() {
    let src = r#"
pub fn bool_slots(xs: &[&str], a: i32, b: i32) -> bool {
    if !opaque_pred(a) {
        return false;
    }
    let mut ok = !opaque_pred(b) && !(opaque_pred(a) || opaque_pred(b));
    while !opaque_pred(a) {
        ok = false;
        break;
    }
    let _kept: Vec<&&str> = xs.iter().filter(|s| !opaque_str(s)).collect();
    let _guarded = match a {
        x if !opaque_pred(x) => true,
        _ => ok,
    };
    _guarded
}

pub fn non_bool_value_not_stays_flagged<T: std::ops::Not>(x: T) -> T::Output {
    let y = opaque_val(x);
    !y
}

pub fn not_compared_to_int_stays_flagged(bits: i32) -> bool {
    if (!opaque_val(bits)) == 0 {
        true
    } else {
        false
    }
}

pub fn int_not_in_bool_slot_still_bitwise(mask: u32) -> u32 {
    if !mask != 0 {
        !mask
    } else {
        mask
    }
}
"#;
    let m = translate_source(src, "src/bool_ctx.rs", &MigrateOptions::default()).expect("translate");
    let by_name: BTreeMap<_, _> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    assert!(
        !by_name["bool_slots"].diag_codes.contains(&"M_AMBIGUOUS_NOT".to_owned()),
        "bool-only syntactic slots must not emit M_AMBIGUOUS_NOT: {:?}",
        by_name["bool_slots"].diag_codes
    );
    assert!(
        by_name["non_bool_value_not_stays_flagged"]
            .diag_codes
            .contains(&"M_AMBIGUOUS_NOT".to_owned()),
        "value-position `!unknown` must stay flagged M_AMBIGUOUS_NOT"
    );
    assert!(
        by_name["not_compared_to_int_stays_flagged"]
            .diag_codes
            .contains(&"M_AMBIGUOUS_NOT".to_owned()),
        "`(!unknown) == 0` must stay flagged M_AMBIGUOUS_NOT"
    );
    assert!(
        m.slime_source.contains("~mask"),
        "known integer `!mask` must stay bitwise `~mask`:\n{}",
        m.slime_source
    );
}

#[test]
fn w32_w64_widening_casts_zip_and_sort_by_key_are_clean_and_lossy_stays_flagged() {
    let src = r#"
pub fn safe_widenings(a: u32, b: i32, c: usize, d: isize) -> (usize, isize, u64, i64) {
    (a as usize, b as isize, c as u64, d as i64)
}

pub fn zip_and_sort_by_key(mut pairs: Vec<(String, u32)>, other: &[u64]) -> usize {
    pairs.sort_by_key(|(_, id)| *id);
    pairs.dedup_by_key(|(_, id)| *id);
    let mut acc = 0usize;
    for ((_, id), &w) in pairs.iter().zip(other.iter()) {
        acc += (*id as usize) + (w as usize);
    }
    acc
}

pub fn lossy_u64_to_f64_stays_flagged(x: u64) -> f64 {
    x as f64
}
"#;
    let m = translate_source(src, "src/widen_iter.rs", &MigrateOptions::default()).expect("translate");
    let by_name: BTreeMap<_, _> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
    assert!(
        !by_name["safe_widenings"].diag_codes.contains(&"M_LOSSY_CAST".to_owned()),
        "lossless W32/W64 widening casts must be clean: {:?}",
        by_name["safe_widenings"].diag_codes
    );
    assert!(
        !by_name["zip_and_sort_by_key"].diag_codes.contains(&"M_DEREF".to_owned()),
        "proven safe `.sort_by_key`/`.dedup_by_key`/`.zip` derefs must be clean: {:?}\n{}",
        by_name["zip_and_sort_by_key"].diag_codes,
        m.slime_source
    );
    assert!(
        by_name["lossy_u64_to_f64_stays_flagged"]
            .diag_codes
            .contains(&"M_LOSSY_CAST".to_owned()),
        "u64 -> f64 must stay flagged M_LOSSY_CAST"
    );
}

#[test]
fn super_glob_expansion_breaks_mod_reexport_cycle_cleanly() {
    let dir = unique_tmp("super-glob");
    let out = unique_tmp("super-glob-out");
    fs::create_dir_all(dir.join("src/hir")).expect("mkdir hir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"glob_cycle_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("Cargo.toml");
    fs::write(dir.join("src/ids.rs"), "pub struct Id(pub u32);\n").expect("ids.rs");
    fs::write(dir.join("src/lib.rs"), "pub mod hir;\npub mod ids;\n").expect("lib.rs");
    fs::write(
        dir.join("src/hir/mod.rs"),
        "use crate::ids::Id;\nmod a;\nmod b;\npub use a::*;\npub use b::*;\n",
    )
    .expect("hir/mod.rs");
    fs::write(
        dir.join("src/hir/a.rs"),
        "use super::*;\npub struct NodeA { pub id: Id }\n",
    )
    .expect("a.rs");
    fs::write(
        dir.join("src/hir/b.rs"),
        "use super::*;\npub fn wrap(x: NodeA) -> Id { x.id }\n",
    )
    .expect("b.rs");

    let _rep = translate_crate(&dir, &out, &MigrateOptions::default()).expect("translate crate");
    let a_slime = fs::read_to_string(out.join("src/hir/a.slime")).expect("read a.slime");
    let b_slime = fs::read_to_string(out.join("src/hir/b.slime")).expect("read b.slime");
    assert!(
        !a_slime.contains("use super.*") && a_slime.contains("use crate.ids.Id"),
        "a.slime should expand `use super.*` to parent imports:\n{a_slime}"
    );
    assert!(
        !b_slime.contains("use super.*")
            && b_slime.contains("use crate.ids.Id")
            && b_slime.contains("use crate.hir.a.*"),
        "b.slime should expand `use super.*` to parent imports and used sibling `a`:\n{b_slime}"
    );
    assert!(
        !a_slime.contains("crate.hir.b"),
        "a.slime must not spuriously import unused sibling `b`:\n{a_slime}"
    );

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn super_glob_preserves_sibling_reexports_non_glob_siblings_and_dep_roots() {
    let base = unique_tmp("super-glob-r2");
    let dep = base.join("dep_pkg");
    let cr = base.join("hub_crate");
    let out = base.join("out");
    fs::create_dir_all(dep.join("src/sub")).expect("mkdir dep");
    fs::create_dir_all(cr.join("src/hub")).expect("mkdir hub");
    fs::write(
        dep.join("Cargo.toml"),
        "[package]\nname = \"dep_pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("dep Cargo.toml");
    fs::write(dep.join("src/lib.rs"), "pub struct Alpha;\npub mod sub;\n").expect("dep lib");
    fs::write(dep.join("src/sub/mod.rs"), "pub struct Beta;\n").expect("dep sub");

    fs::write(
        cr.join("Cargo.toml"),
        "[package]\nname = \"hub_crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\ndep_pkg = { path = \"../dep_pkg\" }\n",
    )
    .expect("cr Cargo.toml");
    fs::write(cr.join("src/ext.rs"), "pub struct Shared;\n").expect("ext.rs");
    fs::write(cr.join("src/lib.rs"), "pub mod ext;\npub mod hub;\n").expect("lib.rs");
    fs::write(
        cr.join("src/hub/mod.rs"),
        "pub mod a;\npub mod c;\npub mod b;\nuse a::*;\nuse c::Helper;\nuse dep_pkg::Alpha;\n",
    )
    .expect("hub/mod.rs");
    fs::write(cr.join("src/hub/a.rs"), "pub use crate::ext::Shared;\n").expect("a.rs");
    fs::write(cr.join("src/hub/c.rs"), "pub struct Helper;\n").expect("c.rs");
    fs::write(
        cr.join("src/hub/b.rs"),
        "use super::*;\npub fn f(s: Shared, h: Helper, x: dep_pkg::sub::Beta) -> dep_pkg::sub::Beta { let _ = (s, h); x }\n",
    )
    .expect("b.rs");

    let _rep = translate_crate(&cr, &out, &MigrateOptions::default()).expect("translate crate");
    let b_slime = fs::read_to_string(out.join("src/hub/b.slime")).expect("read b.slime");
    assert!(
        b_slime.contains("use crate.hub.a.*"),
        "sibling `pub use` re-export must be preserved:\n{b_slime}"
    );
    assert!(
        b_slime.contains("use crate.hub.c.Helper") && !b_slime.contains("\nuse c.Helper"),
        "non-glob sibling import must rewrite to `crate.hub.c.Helper`:\n{b_slime}"
    );
    assert!(
        b_slime.contains("mod dep_pkg") && b_slime.contains("pub use dep_pkg.*"),
        "uncovered `dep_pkg::sub::Beta` must keep `dep_pkg` implicit dep module:\n{b_slime}"
    );

    let _ = fs::remove_dir_all(&base);
}
