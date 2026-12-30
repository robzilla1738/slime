//! Integration tests for L13 workspace trust policy, counts, and obligations.

use std::fs;
use std::path::{Path, PathBuf};

use slime_pkg::{
    format_trust_verify_json, verify_trust_path, Manifest, ObligationStatus, TrustVerifyOptions,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slime_l13_pkg_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir parent");
    }
    fs::write(path, content).expect("write");
}

#[test]
fn parses_workspace_forbid_trusted_and_max_trusted() {
    let m = Manifest::parse(
        "[workspace]\nmembers = [\"a\"]\nforbid_trusted = true\nmax_trusted = 2\n",
    )
    .expect("valid manifest");
    assert!(m.workspace_forbid_trusted);
    assert_eq!(m.workspace_max_trusted, Some(2));

    assert!(Manifest::parse("[workspace]\nmembers = [\"a\"]\nforbid_trusted = \"yes\"\n").is_err());
    assert!(Manifest::parse("[workspace]\nmembers = [\"a\"]\nmax_trusted = -1\n").is_err());
}

#[test]
fn checks_all_obligation_kinds_and_witness_presence() {
    let tmp = TempDir::new("obligations");
    let pkg = tmp.0.join("sys");
    write_file(
        &pkg.join("slime.toml"),
        "[package]\nname = \"sys\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\n",
    );
    write_file(
        &pkg.join("src/lib.slime"),
        concat!(
            "// @slime-obligation(id=\"a1\", kind=\"alignment\", expr=\"align=16\")\n",
            "// @slime-obligation(id=\"a2\", kind=\"alignment\", expr=\"align=10\")\n",
            "// @slime-obligation(id=\"o1\", kind=\"atomic_ordering\", expr=\"op=store,order=release\")\n",
            "// @slime-obligation(id=\"o2\", kind=\"atomic_ordering\", expr=\"op=load,order=release\")\n",
            "// @slime-obligation(id=\"d1\", kind=\"disjoint\", expr=\"a=[0..8],b=[8..16]\")\n",
            "// @slime-obligation(id=\"d2\", kind=\"disjoint\", expr=\"a=[0..8],b=[4..12]\")\n",
            "// @slime-obligation(id=\"b1\", kind=\"bitfield\", expr=\"shift=12,width=40,bits=64\")\n",
            "// @slime-obligation(id=\"b2\", kind=\"bitfield\", expr=\"shift=60,width=8,bits=64\")\n",
            "// @slime-obligation(id=\"l1\", kind=\"exact_layout\", expr=\"size=32,align=8\")\n",
            "// @slime-obligation(id=\"l2\", kind=\"exact_layout\", expr=\"size=30,align=8\")\n",
            "// @slime-obligation(id=\"m1\", kind=\"dma_handoff\", expr=\"from=DEVICE_SUBMITTED,to=DEVICE_CANCELLED\")\n",
            "// @slime-obligation(id=\"m2\", kind=\"dma_handoff\", expr=\"from=DEVICE_SUBMITTED,to=RECLAIMED\")\n",
            "// @slime-obligation(id=\"u1\", kind=\"union_tag\", expr=\"tags=3,covered=3\")\n",
            "// @slime-obligation(id=\"u2\", kind=\"union_tag\", expr=\"tags=3,covered=2\")\n",
            "// @slime-obligation(id=\"r1\", kind=\"provenance\", expr=\"live slot\", witness=\"w_present\")\n",
            "// @slime-obligation(id=\"r2\", kind=\"pinning\", expr=\"pinned\", witness=\"w_missing\")\n",
            "pub fn w_present() -> i32 { 0 }\n",
        ),
    );

    let report = verify_trust_path(&pkg, TrustVerifyOptions::default()).expect("verify");
    assert_eq!(report.proven_count, 0);
    assert_eq!(report.declared_valid_count, 7);
    assert_eq!(report.failed_count, 7);
    assert_eq!(report.runtime_checked_count, 1);
    assert_eq!(report.unproven_count, 1);
    assert!(!report.passed(false));
    let r2 = report.packages[0]
        .obligations
        .iter()
        .find(|o| o.id == "r2")
        .expect("r2");
    assert_eq!(r2.status, ObligationStatus::Unproven);
    let json = format_trust_verify_json(&report);
    assert!(json.contains("\"declared_valid_count\": 7"), "{json}");
}

#[test]
fn round2_parsing_utf8_duplicates_trailing_comments_witnesses_and_non_virtual_root() {
    let tmp = TempDir::new("r2_edge");
    let ws = tmp.0.join("ws");
    write_file(
        &ws.join("slime.toml"),
        "[package]\nname = \"root_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[workspace]\nmembers = [\"member_a\"]\nforbid_trusted = true\n",
    );
    write_file(
        &ws.join("src/lib.slime"),
        concat!(
            "pub fn ok() -> i32 { 0 } // @slime-obligation(id=\"utf8_ok\", kind=\"alignment\", expr=\"align=8\", witness=\"café\")\n",
            "// @slime-obligation(id=\"dup_key\", kind=\"alignment\", expr=\"align=3\", expr=\"align=8\")\n",
            "// @slime-obligation(id=\"unterm\", kind=\"alignment\", expr=\"align=8)\n",
            "// @slime-obligation(id=\"fence_ok\", kind=\"atomic_ordering\", expr=\"op=fence,order=release\")\n",
            "// @slime-obligation(id=\"commented_w\", kind=\"provenance\", expr=\"x\", witness=\"ghost_fn\")\n",
            "/*\nfn ghost_fn() -> i32 { 0 }\n*/\n",
        ),
    );
    write_file(
        &ws.join("member_a/slime.toml"),
        "[package]\nname = \"member_a\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\n",
    );
    write_file(
        &ws.join("member_a/src/lib.slime"),
        "pub fn m() -> i32 { let x = 0i32; let _ = f.<MutPtr<u8>>(x); 0 }\npub fn f<T>(x: i32) -> i32 { x }\n",
    );

    let report = verify_trust_path(&ws, TrustVerifyOptions::default()).expect("verify ws");
    assert_eq!(report.total_trusted_packages, 1, "{:?}", report.packages);
    assert!(report.violations.iter().any(|v| v.contains("member_a")), "{:?}", report.violations);
    let root = report.packages.iter().find(|p| p.name == "root_pkg").expect("root_pkg");
    assert_eq!(root.declared_valid_count, 2, "{:?}", root.obligations);
    assert_eq!(root.failed_count, 2, "{:?}", root.obligations);
    assert_eq!(root.unproven_count, 1, "{:?}", root.obligations);
    let utf8_ob = root.obligations.iter().find(|o| o.id == "utf8_ok").expect("utf8_ok");
    assert_eq!(utf8_ob.witness, "café");
    let member = report.packages.iter().find(|p| p.name == "member_a").expect("member_a");
    assert_eq!(member.raw_ptr_count, 1);
}

#[test]
fn c_prototype_not_accepted_as_witness_and_static_assert_proves_layout() {
    let tmp = TempDir::new("c_witness");
    let hdr = tmp.0.join("sample.h");
    write_file(
        &hdr,
        concat!(
            "/* @slime-obligation(id=\"proto_only\", kind=\"provenance\", expr=\"x\", witness=\"fake_proto\") */\n",
            "void fake_proto(void);\n",
            "/* @slime-obligation(id=\"real_def\", kind=\"pinning\", expr=\"y\", witness=\"real_fn\") */\n",
            "static void real_fn(void) { fake_proto(); }\n",
            "/* @slime-obligation(id=\"lay_ok\", kind=\"exact_layout\", expr=\"size=16,align=8\") */\n",
            "_Static_assert(sizeof(int) == 16, \"ok\");\n",
        ),
    );
    let report = verify_trust_path(&hdr, TrustVerifyOptions::default()).expect("verify h");
    let obs = &report.packages[0].obligations;
    assert_eq!(obs.iter().find(|o| o.id == "proto_only").expect("proto_only").status, ObligationStatus::Unproven);
    assert_eq!(obs.iter().find(|o| o.id == "real_def").expect("real_def").status, ObligationStatus::RuntimeChecked);
    assert_eq!(obs.iter().find(|o| o.id == "lay_ok").expect("lay_ok").status, ObligationStatus::Proven);
}

#[test]
fn enforces_workspace_max_trusted_and_untrusted_inner_attr() {
    let tmp = TempDir::new("max_trusted");
    let ws = tmp.0.join("ws");
    write_file(
        &ws.join("slime.toml"),
        "[workspace]\nmembers = [\"p1\", \"p2\"]\nmax_trusted = 1\n",
    );
    write_file(
        &ws.join("p1/slime.toml"),
        "[package]\nname = \"p1\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\n",
    );
    write_file(&ws.join("p1/src/lib.slime"), "pub fn a() -> i32 { 1 }\n");
    write_file(
        &ws.join("p2/slime.toml"),
        "[package]\nname = \"p2\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &ws.join("p2/src/lib.slime"),
        "@!trusted\npub fn b() -> i32 { 2 }\n",
    );

    let report = verify_trust_path(&ws, TrustVerifyOptions::default()).expect("verify ws");
    assert_eq!(report.total_trusted_packages, 2);
    assert!(
        report.violations.iter().any(|v| v.contains("max_trusted")),
        "{:?}",
        report.violations
    );
    assert!(
        report.violations.iter().any(|v| v.contains("@!trusted")),
        "{:?}",
        report.violations
    );
}
