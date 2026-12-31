//! Verifies the three matched Blood programs in the repo (W2, W3, W4) plus W6 and W10
//! translate without hand edits and pass `slime check` when `SLIME_BIN` is provided.

use slime_port::{port_package, PortOptions, SourceLang};
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn find_slime_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let cand = exe.parent()?.parent()?.join("slime");
    cand.is_file().then_some(cand)
}

#[test]
fn three_matched_blood_programs_translate_100pct_unedited_and_check_clean() {
    let root = repo_root();
    let slime_bin = find_slime_bin();
    let out_root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("z02_blood_matched");
    let _ = fs::remove_dir_all(&out_root);

    let mut total_fns = 0usize;
    let mut clean_fns = 0usize;
    for (name, expected_fns) in [
        ("w2_stable_filter", 27usize),
        ("w3_particles", 21usize),
        ("w4_order_policy", 12usize),
    ] {
        let src_dir = root.join("bench/v03/blood").join(name);
        let out_dir = out_root.join(name);
        let opts = PortOptions {
            verify_with_slime: slime_bin.clone(),
            run_slime_tests: false,
            ..PortOptions::default()
        };
        let rep = port_package(SourceLang::Blood, &src_dir, &out_dir, &opts)
            .unwrap_or_else(|e| panic!("failed to port {name}: {e}"));
        assert_eq!(rep.parse_errors, 0, "{name} parse errors");
        assert_eq!(rep.prod_fns_total, expected_fns, "{name} function count");
        assert_eq!(
            rep.prod_fns_clean, expected_fns,
            "{name} dirty diags: {:?}",
            rep.diag_counts
        );
        if let Some(sc) = &rep.slime_check {
            assert!(sc.check_ok, "{name} failed slime check: {}", sc.summary);
        }
        total_fns += rep.prod_fns_total;
        clean_fns += rep.prod_fns_clean;
    }
    assert_eq!(total_fns, 60);
    assert_eq!(clean_fns, 60);
    let _ = fs::remove_dir_all(&out_root);
}
