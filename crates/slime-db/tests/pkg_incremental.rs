#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use slime_db::SlimeDb;
use slime_pkg::TargetKind;

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_pkg_inc_{tag}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn setup_workspace(tmp: &TempDir) -> (PathBuf, PathBuf, PathBuf) {
    let root = tmp.path();
    write_file(
        &root.join("slime.toml"),
        "[workspace]\nmembers = [\"packages/base\", \"packages/policy\", \"apps/client\"]\n",
    );

    let base_slime = root.join("packages/base/src/lib.slime");
    write_file(
        &root.join("packages/base/slime.toml"),
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &base_slime,
        "fn base_priv(x: i32) -> i32 { x + 1 }\npub fn double(x: i32) -> i32 { base_priv(x) * 2 }\n",
    );

    let policy_slime = root.join("packages/policy/src/lib.slime");
    write_file(
        &root.join("packages/policy/slime.toml"),
        "[package]\nname = \"policy\"\nversion = \"0.1.0\"\n\n[dependencies]\nbase = { path = \"../base\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &policy_slime,
        "use base.{double}\nfn secret_bias() -> i32 { 5 }\npub fn compute(x: i32) -> i32 { double(x) + secret_bias() }\n",
    );

    let client_slime = root.join("apps/client/src/main.slime");
    write_file(
        &root.join("apps/client/slime.toml"),
        "[package]\nname = \"client\"\nversion = \"0.1.0\"\n\n[dependencies]\npolicy = { path = \"../../packages/policy\" }\n\n[[bin]]\nname = \"client\"\npath = \"src/main.slime\"\n",
    );
    write_file(
        &client_slime,
        "use policy.{compute}\npub fn run() -> i32 { compute(10) }\n",
    );

    (base_slime, policy_slime, client_slime)
}

fn diag_fingerprint(db: &SlimeDb) -> Vec<(String, Vec<(String, String)>)> {
    let mut out = Vec::new();
    for pd in db.workspace_diagnostics() {
        let mut ds: Vec<(String, String)> = pd
            .diagnostics
            .iter()
            .map(|d| {
                let code = d.code.map(|c| c.as_str().to_string()).unwrap_or_default();
                (code, d.message.clone())
            })
            .collect();
        ds.sort();
        out.push((pd.package, ds));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn sym_fingerprint(db: &SlimeDb) -> Vec<(String, Vec<String>)> {
    let ws = db.workspace().unwrap();
    let mut out = Vec::new();
    for (pkg_name, pkg) in &ws.packages {
        let key = fs::canonicalize(&pkg.entry_file)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let fid = db.file_id(&key).unwrap();
        let mut syms: Vec<String> = db
            .document_symbols(fid)
            .into_iter()
            .map(|s| s.name)
            .collect();
        syms.sort();
        out.push((pkg_name.clone(), syms));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

type DiagFp = Vec<(String, Vec<(String, String)>)>;
type SymFp = Vec<(String, Vec<String>)>;
type ColdResult = Result<(DiagFp, SymFp), Vec<(String, String)>>;

fn cold_build_fingerprint(base_txt: &str, policy_txt: &str, client_txt: &str) -> ColdResult {
    let cold_tmp = TempDir::new("cold");
    let (cb, cp, cc) = setup_workspace(&cold_tmp);
    write_file(&cb, base_txt);
    write_file(&cp, policy_txt);
    write_file(&cc, client_txt);
    let mut cold = SlimeDb::new();
    match cold.load_workspace(cold_tmp.path(), TargetKind::Native) {
        Ok(_) => Ok((diag_fingerprint(&cold), sym_fingerprint(&cold))),
        Err(graph_diags) => {
            let mut codes: Vec<(String, String)> = graph_diags
                .into_iter()
                .map(|d| {
                    let c = d.code.map(|x| x.as_str().to_string()).unwrap_or_default();
                    (c, d.message)
                })
                .collect();
            codes.sort();
            Err(codes)
        }
    }
}

#[test]
fn private_body_vs_public_sig_and_effect_invalidation_plus_overlay_isolation() {
    let tmp = TempDir::new("invalidation");
    let (_base_p, policy_p, client_p) = setup_workspace(&tmp);
    let disk_policy_before = fs::read_to_string(&policy_p).unwrap();

    let mut db = SlimeDb::new();
    let loaded = db.load_workspace(tmp.path(), TargetKind::Native).unwrap();
    assert_eq!(loaded.len(), 3);

    // 1. Private function body edit in `policy` -> `client` MUST be reused!
    let priv_edit = disk_policy_before.replace("secret_bias() -> i32 { 5 }", "secret_bias() -> i32 { 42 }");
    let r_priv = db.update_overlay(&policy_p, &priv_edit);
    assert!(!r_priv.pub_iface_changed);
    assert!(r_priv.private_body_changed);
    assert!(r_priv.invalidated_dependents.is_empty());
    assert_eq!(r_priv.reused_dependents, vec!["client"]);
    // Unsaved overlay must NEVER touch disk!
    assert_eq!(fs::read_to_string(&policy_p).unwrap(), disk_policy_before);

    // 2. Public signature change in `policy` -> `client` MUST be invalidated!
    let sig_edit = priv_edit.replace(
        "pub fn compute(x: i32) -> i32",
        "pub fn compute(x: i32, bias: i32) -> i32",
    );
    let r_sig = db.update_overlay(&policy_p, &sig_edit);
    assert!(r_sig.pub_iface_changed);
    assert_eq!(r_sig.invalidated_dependents, vec!["client"]);

    // 3. Effect (`uses { Fs }`) change in `policy` -> `client` MUST be invalidated!
    let eff_edit = sig_edit.replace(
        "pub fn compute(x: i32, bias: i32) -> i32",
        "pub fn compute(x: i32, bias: i32) -> i32 uses { Fs }",
    );
    let r_eff = db.update_overlay(&policy_p, &eff_edit);
    assert!(r_eff.pub_iface_changed);
    assert_eq!(r_eff.invalidated_dependents, vec!["client"]);

    // 4. Making `compute` private in `policy` emits E0210 on `client`!
    let hide_edit = eff_edit.replace("pub fn compute", "fn compute");
    let r_hide = db.update_overlay(&policy_p, &hide_edit);
    assert!(r_hide.pub_iface_changed);
    let client_key = fs::canonicalize(&client_p).unwrap().to_string_lossy().into_owned();
    let client_fid = db.file_id(&client_key).unwrap();
    let client_cross = db.cross_pkg_diagnostics_for_file(client_fid);
    assert!(
        client_cross.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0210")),
        "expected E0210 on client, got {client_cross:?}"
    );

    // 5. Cross-package go-to-definition from `client`'s `compute` call after reverting `policy`!
    let _ = db.revert_overlay(&policy_p).unwrap();
    let client_src = fs::read_to_string(&client_p).unwrap();
    let call_off = client_src.find("compute(10)").unwrap() as u32;
    let loc = db.goto_definition_cross_pkg(client_fid, call_off).unwrap();
    let policy_key = fs::canonicalize(&policy_p).unwrap().to_string_lossy().into_owned();
    assert_eq!(db.file_path(loc.file), Some(policy_key.as_str()));
    let comps = db.completions_cross_pkg(client_fid, call_off);
    assert!(comps.iter().any(|c| c.label == "compute"));
}

#[test]
fn randomized_25_edit_sequence_warm_equals_clean_cold_build_every_step() {
    let tmp = TempDir::new("rand25");
    let (base_p, policy_p, client_p) = setup_workspace(&tmp);

    let mut base_txt = fs::read_to_string(&base_p).unwrap();
    let mut policy_txt = fs::read_to_string(&policy_p).unwrap();
    let mut client_txt = fs::read_to_string(&client_p).unwrap();

    let mut db = SlimeDb::new();
    db.load_workspace(tmp.path(), TargetKind::Native).unwrap();

    // Deterministic xorshift32 sequence driving 25 diverse multi-package edits.
    let mut rng: u32 = 0xC0FF_EE42;
    let mut next_u32 = || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng
    };

    for step in 0..25u32 {
        let pick = next_u32() % 7;
        match pick {
            0 => {
                base_txt = format!("// step {step}\n{base_txt}");
                let _ = db.update_overlay(&base_p, &base_txt);
            }
            1 => {
                let n = (next_u32() % 50) + 1;
                policy_txt = format!(
                    "use base.{{double}}\nfn secret_bias() -> i32 {{ {n} }}\npub fn compute(x: i32) -> i32 {{ double(x) + secret_bias() }}\n"
                );
                let _ = db.update_overlay(&policy_p, &policy_txt);
            }
            2 => {
                base_txt = "fn base_priv(x: i32) -> i32 { x + 1 }\nfn double(x: i32) -> i32 { base_priv(x) * 2 }\n".to_string();
                let _ = db.update_overlay(&base_p, &base_txt);
            }
            3 => {
                let k = (next_u32() % 9) + 1;
                base_txt = format!("fn base_priv(x: i32) -> i32 {{ x + {k} }}\npub fn double(x: i32) -> i32 {{ base_priv(x) * 2 }}\n");
                let _ = db.update_overlay(&base_p, &base_txt);
            }
            4 => {
                policy_txt = "use base.{double}\npub fn compute_v2(x: i32) -> i32 { double(x) }\n".to_string();
                let _ = db.update_overlay(&policy_p, &policy_txt);
            }
            5 => {
                policy_txt = "use base.{double}\npub fn compute(x: i32) -> i32 uses { Clock } { double(x) }\n".to_string();
                let _ = db.update_overlay(&policy_p, &policy_txt);
            }
            _ => {
                let v = (next_u32() % 20) + 1;
                client_txt = if next_u32() % 2 == 0 {
                    format!("use policy.{{compute}}\npub fn run() -> i32 {{ compute({v}) }}\n")
                } else {
                    format!("use policy.{{missing_sym}}\npub fn run() -> i32 {{ {v} }}\n")
                };
                let _ = db.update_overlay(&client_p, &client_txt);
            }
        }

        let warm_diags = diag_fingerprint(&db);
        let warm_syms = sym_fingerprint(&db);
        match cold_build_fingerprint(&base_txt, &policy_txt, &client_txt) {
            Ok((cold_diags, cold_syms)) => {
                assert_eq!(warm_diags, cold_diags, "step {step} (pick={pick}) diag mismatch!");
                assert_eq!(warm_syms, cold_syms, "step {step} (pick={pick}) symbol mismatch!");
            }
            Err(cold_graph_errs) => {
                let mut warm_cross: Vec<(String, String)> = db
                    .workspace()
                    .unwrap()
                    .packages
                    .values()
                    .flat_map(|p| p.cross_diagnostics.iter())
                    .map(|d| {
                        let c = d.code.map(|x| x.as_str().to_string()).unwrap_or_default();
                        (c, d.message.clone())
                    })
                    .collect();
                warm_cross.sort();
                assert_eq!(
                    warm_cross, cold_graph_errs,
                    "step {step} (pick={pick}) cross-pkg graph error mismatch!"
                );
            }
        }
    }
}

#[test]
fn overlay_imports_share_module_visibility_aliases_and_diagnostics_with_clean_builds() {
    let tmp = TempDir::new("modules");
    let (_, policy, client) = setup_workspace(&tmp);
    let source = "pub mod tax\npub fn compute(x: i32) -> i32 { x }\n";
    write_file(&policy, source);
    write_file(
        &policy.with_file_name("tax.slime"),
        "pub fn rate() -> i32 { 1 }\nfn secret() -> i32 { 2 }\n",
    );
    let mut db = SlimeDb::new();
    db.load_workspace(tmp.path(), TargetKind::Native).unwrap();
    let valid = "use policy.tax.{rate as local}\npub fn run() -> i32 { local() }\n";
    let file = db.update_overlay(&client, valid).file;
    assert!(db.cross_pkg_diagnostics_for_file(file).is_empty());
    for (import, code) in [
        ("use policy.tax.secret", "E0210"),
        ("use policy.tax.absent", "E0203"),
        ("use policy.missing.*", "E0203"),
        ("use unknown.compute", "E0202"),
        ("use policy.tax.{rate as run}", "E0211"),
    ] {
        let text = format!("{import}\npub fn run() -> i32 {{ 0 }}\n");
        db.update_overlay(&client, &text);
        let diagnostics = db.cross_pkg_diagnostics_for_file(file);
        assert_eq!(diagnostics.len(), 1, "{import}: {diagnostics:?}");
        assert_eq!(diagnostics[0].labels[0].span.file, file);
        assert_eq!(diagnostics[0].code.unwrap().as_str(), code);
        write_file(&client, &text);
        let errors = SlimeDb::new().load_workspace(tmp.path(), TargetKind::Native).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(diagnostics[0].message, errors[0].message);
        assert_eq!(diagnostics[0].code, errors[0].code);
    }
    db.update_overlay(&client, valid);
    db.update_overlay(&policy, source.replace("pub mod", "mod"));
    let diagnostics = db.cross_pkg_diagnostics_for_file(file);
    assert_eq!(diagnostics[0].code.unwrap().as_str(), "E0210");
    db.revert_overlay(&policy).unwrap();
    assert!(db.cross_pkg_diagnostics_for_file(file).is_empty());
}

#[test]
fn reload_preserves_unsaved_sources_and_switches_pointer_layout() {
    let tmp = TempDir::new("target");
    let (_, _, client) = setup_workspace(&tmp);
    let disk = fs::read_to_string(&client).unwrap();
    let mut db = SlimeDb::new();
    db.load_workspace(tmp.path(), TargetKind::Native).unwrap();
    let unsaved = "pub fn max_index() -> usize { 4294967296 }";
    let file = db.update_overlay(&client, unsaved).file;
    assert!(db.diagnostics(file).is_empty(), "{}", db.diagnostics_human(file));

    db.load_workspace(tmp.path(), TargetKind::Web).unwrap();
    assert_eq!(db.source(file), Some(unsaved));
    assert!(db.diagnostics_human(file).contains("E0319"));
    assert!(db.verified_mir(file).is_none());

    db.load_workspace(tmp.path(), TargetKind::Native).unwrap();
    assert_eq!(db.source(file), Some(unsaved));
    assert!(db.diagnostics(file).is_empty());
    assert!(db.verified_mir(file).is_some());
    assert_eq!(fs::read_to_string(&client).unwrap(), disk);
    db.revert_overlay(&client).unwrap();
    assert_eq!(db.source(file), Some(disk.as_str()));
}

#[test]
fn fine_grained_cross_pkg_symbol_field_and_variant_invalidation() {
    let tmp = TempDir::new("fine_proj");
    let root = tmp.path();
    write_file(
        &root.join("slime.toml"),
        "[workspace]\nmembers = [\"packages/base\", \"packages/reader\", \"packages/builder\", \"packages/unrelated\", \"packages/mid\", \"apps/leaf_x\", \"apps/leaf_y\"]\n",
    );
    let base_p = root.join("packages/base/src/lib.slime");
    write_file(
        &root.join("packages/base/slime.toml"),
        "[package]\nname = \"base\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    let base_orig = "\
@copy pub struct Point { pub x: i32, pub y: i32 }
@copy pub enum Mode { A, B(i32) }
pub fn used_fn(n: i32) -> i32 { n + 1 }
pub fn unused_fn(n: i32) -> i32 { n * 2 }
";
    write_file(&base_p, base_orig);

    write_file(
        &root.join("packages/reader/slime.toml"),
        "[package]\nname = \"reader\"\nversion = \"0.1.0\"\n\n[dependencies]\nbase = { path = \"../base\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("packages/reader/src/lib.slime"),
        "use base.{Point, Mode, used_fn}\npub fn read_x(p: Point) -> i32 { p.x + used_fn(0) }\npub fn open_mode(m: Mode) -> i32 { match m { Mode.A => 1, _ => 0 } }\n",
    );

    write_file(
        &root.join("packages/builder/slime.toml"),
        "[package]\nname = \"builder\"\nversion = \"0.1.0\"\n\n[dependencies]\nbase = { path = \"../base\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("packages/builder/src/lib.slime"),
        "use base.{Point, Mode}\npub fn make() -> Point { Point { x: 1, y: 2 } }\npub fn all_mode(m: Mode) -> i32 { match m { Mode.A => 1, Mode.B(v) => v } }\n",
    );

    write_file(
        &root.join("packages/unrelated/slime.toml"),
        "[package]\nname = \"unrelated\"\nversion = \"0.1.0\"\n\n[dependencies]\nbase = { path = \"../base\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("packages/unrelated/src/lib.slime"),
        "use base.{used_fn}\npub fn call_used() -> i32 { used_fn(5) }\n",
    );

    write_file(
        &root.join("packages/mid/slime.toml"),
        "[package]\nname = \"mid\"\nversion = \"0.1.0\"\n\n[dependencies]\nbase = { path = \"../base\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("packages/mid/src/lib.slime"),
        "use base.{Point}\npub fn forward(p: Point) -> Point { p }\n",
    );

    write_file(
        &root.join("apps/leaf_x/slime.toml"),
        "[package]\nname = \"leaf_x\"\nversion = \"0.1.0\"\n\n[dependencies]\nmid = { path = \"../../packages/mid\" }\n\n[[bin]]\nname = \"leaf_x\"\npath = \"src/main.slime\"\n",
    );
    write_file(
        &root.join("apps/leaf_x/src/main.slime"),
        "use mid.{forward}\npub fn get_x(p: Point) -> i32 { let q = forward(p)\nq.x }\n",
    );

    write_file(
        &root.join("apps/leaf_y/slime.toml"),
        "[package]\nname = \"leaf_y\"\nversion = \"0.1.0\"\n\n[dependencies]\nmid = { path = \"../../packages/mid\" }\n\n[[bin]]\nname = \"leaf_y\"\npath = \"src/main.slime\"\n",
    );
    write_file(
        &root.join("apps/leaf_y/src/main.slime"),
        "use mid.{forward}\npub fn get_y(p: Point) -> i32 { let q = forward(p)\nq.y }\n",
    );

    let mut db = SlimeDb::new();
    db.load_workspace(root, TargetKind::Native).unwrap();

    // 1. Changing unrelated `pub fn unused_fn` invalidates ZERO dependents!
    let r_unused = db.update_overlay(
        &base_p,
        base_orig.replace("unused_fn(n: i32) -> i32", "unused_fn(n: i32, k: i32) -> i32"),
    );
    assert!(r_unused.pub_iface_changed);
    assert!(r_unused.changed_projections.contains(&"fn:unused_fn".to_owned()));
    assert!(r_unused.invalidated_dependents.is_empty(), "{r_unused:?}");
    assert!(r_unused.reused_dependents.contains(&"reader".to_owned()));
    assert!(r_unused.reused_dependents.contains(&"builder".to_owned()));
    assert!(r_unused.reused_dependents.contains(&"unrelated".to_owned()));

    // 2. Adding field `z: i32` to `Point` invalidates `builder` (struct literal)
    //    and leaves `reader` (only reads `p.x`) and `unrelated` reused!
    let r_field = db.update_overlay(
        &base_p,
        base_orig.replace("pub y: i32 }", "pub y: i32, pub z: i32 }"),
    );
    assert!(r_field.changed_projections.contains(&"struct_shape:Point".to_owned()));
    assert!(r_field.changed_projections.contains(&"field:Point.z".to_owned()));
    assert!(r_field.invalidated_dependents.contains(&"builder".to_owned()), "{r_field:?}");
    assert!(!r_field.invalidated_dependents.contains(&"reader".to_owned()), "{r_field:?}");
    assert!(!r_field.invalidated_dependents.contains(&"unrelated".to_owned()), "{r_field:?}");
    assert!(r_field.reused_dependents.contains(&"reader".to_owned()));
    assert!(r_field.reused_dependents.contains(&"unrelated".to_owned()));

    // 3. Changing `Point.y` type invalidates `builder` (uses `y`), NOT `reader` (only `x`),
    //    and NOT `unrelated`!
    let r_y = db.update_overlay(
        &base_p,
        base_orig.replace("pub y: i32 }", "pub y: f32 }"),
    );
    assert!(r_y.changed_projections.contains(&"field:Point.y".to_owned()));
    assert!(r_y.invalidated_dependents.contains(&"builder".to_owned()), "{r_y:?}");
    assert!(!r_y.invalidated_dependents.contains(&"reader".to_owned()), "{r_y:?}");
    assert!(!r_y.invalidated_dependents.contains(&"unrelated".to_owned()), "{r_y:?}");

    // 4. Adding variant `C` to `Mode` invalidates `builder` (exhaustive match)
    //    and leaves `reader` (open `_ => 0` match) and `unrelated` reused!
    let r_var = db.update_overlay(
        &base_p,
        base_orig.replace("B(i32) }", "B(i32), C }"),
    );
    assert!(r_var.changed_projections.contains(&"enum_variants:Mode".to_owned()));
    assert!(r_var.changed_projections.contains(&"variant:Mode.C".to_owned()));
    assert!(r_var.invalidated_dependents.contains(&"builder".to_owned()), "{r_var:?}");
    assert!(!r_var.invalidated_dependents.contains(&"reader".to_owned()), "{r_var:?}");
    assert!(!r_var.invalidated_dependents.contains(&"unrelated".to_owned()), "{r_var:?}");

    // 5. Transitive field projection through `mid`: changing `Point.x` invalidates
    //    `leaf_x` (reads `forward(p).x`) and leaves `leaf_y` (reads `forward(p).y`) reused!
    let r_tx = db.update_overlay(
        &base_p,
        base_orig.replace("pub x: i32", "pub x: f32"),
    );
    assert!(r_tx.changed_projections.contains(&"field:Point.x".to_owned()));
    assert!(r_tx.invalidated_dependents.contains(&"leaf_x".to_owned()), "{r_tx:?}");
    assert!(!r_tx.invalidated_dependents.contains(&"leaf_y".to_owned()), "{r_tx:?}");
    assert!(r_tx.reused_dependents.contains(&"leaf_y".to_owned()), "{r_tx:?}");
}

#[test]
fn cross_pkg_ast_projection_edge_cases_never_under_invalidate() {
    let tmp = TempDir::new("fine_proj_edges");
    let root = tmp.path();
    let members = [
        "packages/core",
        "packages/glob_unit",
        "packages/glob_open",
        "packages/imported_unit",
        "packages/call_match",
        "packages/field_chain",
        "packages/method_chain",
        "packages/shorthand_open",
        "packages/shorthand_closed",
        "packages/shadow_block",
        "packages/shadow_untyped",
        "packages/unrelated",
    ];
    let members_toml = members
        .iter()
        .map(|m| format!("\"{m}\""))
        .collect::<Vec<_>>()
        .join(", ");
    write_file(&root.join("slime.toml"), &format!("[workspace]\nmembers = [{members_toml}]\n"));

    let core_p = root.join("packages/core/src/lib.slime");
    write_file(
        &root.join("packages/core/slime.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    let core_orig = "\
@copy pub struct Point { pub x: i32, pub y: i32 }
@copy pub struct Other { pub x: i32, pub y: i32 }
@copy pub struct Wrap { pub mode: Mode }
@copy pub enum Mode { A, B }
impl Point { pub fn norm(self) -> i32 { self.x + self.y } }
pub fn get_mode() -> Mode { Mode.A }
pub fn make_point() -> Point { Point { x: 1, y: 2 } }
pub fn make_other() -> Other { Other { x: 3, y: 4 } }
";
    write_file(&core_p, core_orig);

    let add_pkg = |name: &str, src: &str| {
        write_file(
            &root.join(format!("packages/{name}/slime.toml")),
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = {{ path = \"../core\" }}\n\n[lib]\npath = \"src/lib.slime\"\n"),
        );
        write_file(&root.join(format!("packages/{name}/src/lib.slime")), src);
    };

    // 1. Bare unit enum variants under glob import (`use core.*`) vs open match (`_`).
    add_pkg(
        "glob_unit",
        "use core.*\npub fn f(m: Mode) -> i32 { match m { A => 1, B => 2 } }\n",
    );
    add_pkg(
        "glob_open",
        "use core.*\npub fn f(m: Mode) -> i32 { match m { A => 1, _ => 0 } }\n",
    );
    // 1b. Bare imported unit enum variants (`use core.Mode.{A, B}` via overlay so
    //     we exercise the explicit `alias_to_dep` branch of `pat_is_catch_all`).
    let imported_unit_p = root.join("packages/imported_unit/src/lib.slime");
    add_pkg(
        "imported_unit",
        "use core.{Mode}\npub fn f(m: Mode) -> i32 { match m { Mode.A => 1, _ => 0 } }\n",
    );
    // 2. Non-local match scrutinee (`match get_mode() { Mode.A => ..., Mode.B => ... }`).
    add_pkg(
        "call_match",
        "use core.{get_mode, Mode}\npub fn f() -> i32 { match get_mode() { Mode.A => 1, Mode.B => 2 } }\n",
    );
    // 3. Non-local field base (`make_point().x`).
    add_pkg("field_chain", "use core.{make_point}\npub fn f() -> i32 { make_point().x }\n");
    // 4. Non-local method receiver (`make_point().norm()`).
    add_pkg("method_chain", "use core.{make_point}\npub fn f() -> i32 { make_point().norm() }\n");
    // 5. Open vs closed EnumShorthand on non-local scrutinees.
    add_pkg(
        "shorthand_open",
        "use core.{get_mode}\npub fn f() -> i32 { if let .A = get_mode() { 1 } else { 0 } }\n",
    );
    add_pkg(
        "shorthand_closed",
        "use core.{Wrap}\npub fn f(w: Wrap) -> i32 { match w.mode { .A => 1, .B => 2 } }\n",
    );
    // 6. Block-scoped shadowing: inner `let p: Other` must not overwrite outer `p: Point`.
    add_pkg(
        "shadow_block",
        "use core.{Point, Other, make_other}\npub fn f(p: Point) -> i32 { let _q = { let p: Other = make_other()\np.y }\np.x }\n",
    );
    // 7. Untyped shadowing: inner `let p = make_other()` must drop outer `p: Point` in inner scope.
    add_pkg(
        "shadow_untyped",
        "use core.{Point, make_other}\npub fn f(p: Point) -> i32 { let _q = { let p = make_other()\np.x }\np.y }\n",
    );
    // Control package touching only `Other.y`.
    add_pkg("unrelated", "use core.{Other}\npub fn f(o: Other) -> i32 { o.y }\n");

    let mut db = SlimeDb::new();
    db.load_workspace(root, TargetKind::Native).unwrap();
    db.update_overlay(
        &imported_unit_p,
        "use core.Mode.{A, B}\npub fn f(m: Mode) -> i32 { match m { A => 1, B => 2 } }\n",
    );
    let imported_projs = &db.workspace().unwrap().packages["imported_unit"].used_dep_projections["core"];
    assert!(
        imported_projs.contains("enum_variants:Mode") || imported_projs.contains("enum_variants:*"),
        "missing enum_variants for imported_unit: {imported_projs:?}"
    );

    // A. Adding variant `C` to `Mode` must invalidate glob_unit, imported_unit, call_match, and
    //    shorthand_closed — and leave glob_open, shorthand_open, field_chain, method_chain, and unrelated reused!
    let r_var = db.update_overlay(&core_p, core_orig.replace("A, B }", "A, B, C }"));
    assert!(r_var.changed_projections.contains(&"enum_variants:Mode".to_owned()), "{r_var:?}");
    for must_inv in ["glob_unit", "imported_unit", "call_match", "shorthand_closed"] {
        assert!(r_var.invalidated_dependents.contains(&must_inv.to_owned()), "missing {must_inv}: {r_var:?}");
    }
    for must_reuse in ["glob_open", "shorthand_open", "field_chain", "method_chain", "shadow_block", "unrelated"] {
        assert!(!r_var.invalidated_dependents.contains(&must_reuse.to_owned()), "unexpected {must_reuse}: {r_var:?}");
    }

    // B. Changing `Mode.A` payload (`A` -> `A(i32)`) must invalidate glob_open and shorthand_open too!
    db.update_overlay(&core_p, core_orig);
    let r_var_a = db.update_overlay(&core_p, core_orig.replace("Mode { A, B }", "Mode { A(i32), B }"));
    assert!(r_var_a.changed_projections.contains(&"variant:Mode.A".to_owned()), "{r_var_a:?}");
    assert!(r_var_a.invalidated_dependents.contains(&"glob_open".to_owned()), "{r_var_a:?}");
    assert!(r_var_a.invalidated_dependents.contains(&"shorthand_open".to_owned()), "{r_var_a:?}");
    assert!(!r_var_a.invalidated_dependents.contains(&"unrelated".to_owned()), "{r_var_a:?}");

    // C. Changing `Point.x` type must invalidate field_chain and shadow_block
    //    (outer `p: Point` preserved past inner `let p: Other`), NOT unrelated!
    db.update_overlay(&core_p, core_orig);
    let r_px = db.update_overlay(
        &core_p,
        core_orig.replace("struct Point { pub x: i32", "struct Point { pub x: f32"),
    );
    assert!(r_px.changed_projections.contains(&"field:Point.x".to_owned()), "{r_px:?}");
    assert!(r_px.invalidated_dependents.contains(&"field_chain".to_owned()), "{r_px:?}");
    assert!(r_px.invalidated_dependents.contains(&"shadow_block".to_owned()), "{r_px:?}");
    assert!(!r_px.invalidated_dependents.contains(&"unrelated".to_owned()), "{r_px:?}");

    // D. Changing `Other.x` type must invalidate shadow_untyped (because inner `p.x`
    //    did not falsely stick to outer `Point`), NOT shadow_block (which only read `Other.y`)!
    db.update_overlay(&core_p, core_orig);
    let r_ox = db.update_overlay(
        &core_p,
        core_orig.replace("struct Other { pub x: i32", "struct Other { pub x: f32"),
    );
    assert!(r_ox.changed_projections.contains(&"field:Other.x".to_owned()), "{r_ox:?}");
    assert!(r_ox.invalidated_dependents.contains(&"shadow_untyped".to_owned()), "{r_ox:?}");
    assert!(!r_ox.invalidated_dependents.contains(&"shadow_block".to_owned()), "{r_ox:?}");
    assert!(!r_ox.invalidated_dependents.contains(&"unrelated".to_owned()), "{r_ox:?}");

    // E. Changing `Point.norm` signature must invalidate method_chain, NOT field_chain or unrelated!
    db.update_overlay(&core_p, core_orig);
    let r_norm = db.update_overlay(
        &core_p,
        core_orig.replace("pub fn norm(self) -> i32", "pub fn norm(self, scale: i32) -> i32"),
    );
    assert!(r_norm.changed_projections.contains(&"fn:Point.norm".to_owned()), "{r_norm:?}");
    assert!(r_norm.invalidated_dependents.contains(&"method_chain".to_owned()), "{r_norm:?}");
    assert!(!r_norm.invalidated_dependents.contains(&"field_chain".to_owned()), "{r_norm:?}");
    assert!(!r_norm.invalidated_dependents.contains(&"unrelated".to_owned()), "{r_norm:?}");
}

#[test]
fn edition_is_preserved_through_edit_recovery_and_invalidates_unchanged_overlays() {
    use slime_vm::{Value, Vm};
    let tmp = TempDir::new("edition");
    let manifest = tmp.path().join("slime.toml");
    let entry = tmp.path().join("src/lib.slime");
    write_file(&manifest, "[package]\nname = \"app\"\nedition = \"0.5\"\n");
    let code = r#"pub fn read() -> i32 {
    let x = 1i32
    if "{x}" == "2" { 1i32 } else { 0i32 }
}
fn other() -> i32 { 42i32 }
"#;
    write_file(&entry, code);
    let mut db = SlimeDb::new();
    db.load_package(tmp.path(), TargetKind::Native)
        .expect("load 0.5 package");
    let edited = code.replace("x = 1", "x = 2");
    let fid = db.update_overlay(&entry, &edited).file;
    let value = |db: &SlimeDb| {
        Vm::new(db.verified_mir(fid).expect("verified overlay")).call_by_name("read", vec![])
    };
    assert_eq!(value(&db), Ok(Value::I32(1)));
    db.update_overlay(&entry, edited.replace("{x}", "{undefined}"));
    assert!(db.verified_mir(fid).is_none());
    db.update_overlay(&entry, &edited);
    assert_eq!(value(&db), Ok(Value::I32(1)));
    assert!(db.diagnostics(fid).is_empty());

    write_file(&manifest, "[package]\nname = \"app\"\nedition = \"0.4\"\n");
    db.load_package(tmp.path(), TargetKind::Native)
        .expect("reload 0.4 package");
    assert_eq!(db.source(fid), Some(edited.as_str()));
    assert_eq!(value(&db), Ok(Value::I32(0)));
    assert!(db
        .diagnostics(fid)
        .iter()
        .any(|d| d.code.is_some_and(|code| code.as_str() == "W0101")));
    assert_eq!(fs::read_to_string(entry).expect("read disk source"), code);
}
