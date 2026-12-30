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
            "slime_b02_inc_{tag}_{}_{}",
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

#[test]
fn duplicate_test_names_preserve_sibling_dep_projections() {
    let tmp = TempDir::new("dup_tests");
    let root = tmp.path();
    write_file(
        &root.join("slime.toml"),
        "[workspace]\nmembers = [\"packages/core\", \"packages/consumer\"]\n",
    );
    let core_p = root.join("packages/core/src/lib.slime");
    write_file(
        &root.join("packages/core/slime.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    let core_src = "@copy pub struct Point { pub x: i32, pub y: i32 }\n";
    write_file(&core_p, core_src);

    let consumer_p = root.join("packages/consumer/src/lib.slime");
    write_file(
        &root.join("packages/consumer/slime.toml"),
        "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    let consumer_proj_src = "\
use core.{Point}
test \"dup\" {
    let _keep = |p: Point| p.x
    assert true
}
test \"dup\" {
    let _keep = |p: Point| p.y
    assert true
}
";
    write_file(&consumer_p, consumer_proj_src);

    let mut db = SlimeDb::new();
    db.load_workspace(root, TargetKind::Native).unwrap();

    // Edit only the first `test "dup"` body (which uses `Point.x`). The sibling
    // `test "dup"` still reads `Point.y` and must stay tracked in dep projections.
    let edited_first = consumer_proj_src.replacen("assert true", "assert 1 == 1", 1);
    let r_edit = db.update_overlay(&consumer_p, &edited_first);
    assert!(!r_edit.pub_iface_changed);
    assert!(r_edit.invalidated_dependents.is_empty());

    let used = &db.workspace().unwrap().packages["consumer"].used_dep_projections["core"];
    assert!(
        used.contains("field:Point.x"),
        "control failed: missing field:Point.x in used_dep_projections: {used:?}"
    );
    assert!(
        used.contains("field:Point.y"),
        "missing field:Point.y after editing sibling dup test: {used:?}"
    );

    // Passing control: editing `Point.x` invalidates `consumer`.
    let r_x = db.update_overlay(&core_p, core_src.replace("pub x: i32", "pub x: f32"));
    assert!(
        r_x.invalidated_dependents.contains(&"consumer".to_owned()),
        "control failed: changing Point.x did not invalidate consumer: {r_x:?}"
    );

    // Restore core, then change `Point.y` (referenced only by the unedited sibling `test "dup"`).
    let _ = db.update_overlay(&core_p, core_src);
    let r_y = db.update_overlay(&core_p, core_src.replace("pub y: i32", "pub y: f32"));
    assert!(
        r_y.invalidated_dependents.contains(&"consumer".to_owned()),
        "changing Point.y failed to invalidate consumer after editing sibling dup test: {r_y:?}"
    );
}

#[test]
fn comment_only_edit_skips_check_and_dependents() {
    let tmp = TempDir::new("comment_noop");
    let root = tmp.path();
    write_file(
        &root.join("slime.toml"),
        "[workspace]\nmembers = [\"packages/core\", \"packages/consumer\"]\n",
    );
    let core_p = root.join("packages/core/src/lib.slime");
    write_file(
        &root.join("packages/core/slime.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    let core_src = "pub fn add(a: i32, b: i32) -> i32 { a + b }\n";
    write_file(&core_p, core_src);

    let consumer_p = root.join("packages/consumer/src/lib.slime");
    write_file(
        &root.join("packages/consumer/slime.toml"),
        "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &consumer_p,
        "use core.{add}\npub fn run() -> i32 { add(1, 2) }\n",
    );

    let mut db = SlimeDb::new();
    db.load_workspace(root, TargetKind::Native).unwrap();
    let rep = db.update_overlay(&core_p, format!("// harmless note\n{core_src}"));
    assert!(rep.file_report.check_skipped);
    assert!(!rep.pub_iface_changed);
    assert!(rep.invalidated_dependents.is_empty());
    assert_eq!(rep.reused_dependents, vec!["consumer"]);
}

fn current_rss_bytes() -> u64 {
    #[cfg(target_os = "linux")]
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                if let Some(kb) = rest.split_ascii_whitespace().next().and_then(|v| v.parse::<u64>().ok()) {
                    return kb.saturating_mul(1024);
                }
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    if let Ok(out) = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
    {
        if let Ok(s) = std::str::from_utf8(&out.stdout) {
            if let Ok(kb) = s.trim().parse::<u64>() {
                return kb.saturating_mul(1024);
            }
        }
    }
    0
}

fn percentiles(mut samples: Vec<u64>) -> (u64, u64, u64) {
    samples.sort_unstable();
    let p50 = samples[samples.len() / 2];
    let p95 = samples[(samples.len() * 95).div_ceil(100).saturating_sub(1)];
    let max = *samples.last().unwrap_or(&0);
    (p50, p95, max)
}

#[test]
#[ignore = "1,000,000-LOC 4-package cold check and warm-edit latency/RSS benchmark"]
fn multi_pkg_1m_benchmark() {
    use std::fmt::Write as _;
    use std::time::Instant;

    let total_target = 1_000_000usize;
    let per_pkg = total_target / 4;
    let gen_rules = |prefix: &str, lines: usize| {
        let mut s = String::with_capacity(lines * 24);
        let count = lines.saturating_sub(20) / 10;
        for i in 0..count {
            writeln!(
                s,
                "fn {prefix}_rule_{i}(units: i32) -> i32 {{\n    let cost = units * {}\n    let adjusted = cost + 10\n    let discount = if adjusted > 500 {{\n        20\n    }} else {{\n        0\n    }}\n    adjusted - discount\n}}",
                (i % 31) + 1
            )
            .unwrap();
        }
        (s, count)
    };
    let tmp = TempDir::new("warm1m");
    let root = tmp.path();
    write_file(
        &root.join("slime.toml"),
        "[workspace]\nmembers = [\"packages/core\", \"packages/math\", \"packages/engine\", \"apps/app\"]\n",
    );
    write_file(
        &root.join("packages/core/slime.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("packages/math/slime.toml"),
        "[package]\nname = \"math\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("packages/engine/slime.toml"),
        "[package]\nname = \"engine\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\nmath = { path = \"../math\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &root.join("apps/app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nengine = { path = \"../../packages/engine\" }\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
    );
    let (core_rules, rule_count) = gen_rules("c", per_pkg);
    let (math_rules, _) = gen_rules("m", per_pkg);
    let (engine_rules, _) = gen_rules("e", per_pkg);
    let (app_rules, _) = gen_rules("a", per_pkg);
    let render_core = |price: u32, extra_field: bool, used_sig: bool, note: &str, broken: bool| {
        let z = if extra_field { ", pub z: i32" } else { "" };
        let used_p = if used_sig { ", bias: i32" } else { "" };
        let body = if broken {
            "true".to_owned()
        } else {
            format!("{price}")
        };
        format!(
            "// {note}\n@copy pub struct Point {{ pub x: i32, pub y: i32{z} }}\n@copy pub enum Mode {{ A, B(i32) }}\nfn core_priv() -> i32 {{ {body} }}\npub fn core_used(x: i32{used_p}) -> i32 {{ x + core_priv() }}\n{core_rules}"
        )
    };
    let core_p = root.join("packages/core/src/lib.slime");
    let math_p = root.join("packages/math/src/lib.slime");
    let engine_p = root.join("packages/engine/src/lib.slime");
    let app_p = root.join("apps/app/src/main.slime");
    let core_init = render_core(7, false, false, "", false);
    let math_init = format!("use core.{{Point, core_used}}\nfn math_priv() -> i32 {{ 3 }}\npub fn math_read_x(p: Point) -> i32 {{ p.x + core_used(math_priv()) }}\n{math_rules}");
    let engine_init = format!("use core.{{Point, Mode}}\nuse math.{{math_read_x}}\nfn engine_priv() -> i32 {{ 5 }}\npub fn engine_make() -> Point {{ Point {{ x: engine_priv(), y: 2 }} }}\npub fn engine_mode(m: Mode) -> i32 {{ match m {{ Mode.A => 1, Mode.B(v) => v }} }}\npub fn engine_tick() -> i32 {{ math_read_x(engine_make()) }}\n{engine_rules}");
    let app_init = format!("use engine.{{engine_tick}}\nfn app_priv() -> i32 {{ 9 }}\npub fn app_run() -> i32 {{ engine_tick() + app_priv() }}\n{app_rules}");
    let total_lines = core_init.lines().count()
        + math_init.lines().count()
        + engine_init.lines().count()
        + app_init.lines().count();
    write_file(&core_p, &core_init);
    write_file(&math_p, &math_init);
    write_file(&engine_p, &engine_init);
    write_file(&app_p, &app_init);

    let mut db = SlimeDb::new();
    let t_cold = Instant::now();
    let loaded = db.load_workspace(root, TargetKind::Native).unwrap();
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(loaded.len(), 4);
    let rss_cold = current_rss_bytes();

    let iters = 10usize;
    let last_rule = rule_count - 1;
    let edit_rule = |orig: &str, prefix: &str, step: usize| {
        let needle = format!("fn {prefix}_rule_{last_rule}(units: i32) -> i32 {{\n    let cost = units * ");
        let pos = orig.find(&needle).unwrap() + needle.len();
        let end = orig[pos..].find('\n').unwrap() + pos;
        let mut next = String::with_capacity(orig.len() + 8);
        next.push_str(&orig[..pos]);
        let _ = write!(next, "{}", 2 + (step % 25));
        next.push_str(&orig[end..]);
        next
    };

    let mut leaf_us = Vec::with_capacity(iters);
    let mut app_leaf_us = Vec::with_capacity(iters);
    let mut body_us = Vec::with_capacity(iters);
    let mut used_sig_us = Vec::with_capacity(iters);
    let mut field_add_us = Vec::with_capacity(iters);
    let mut trivia_same_us = Vec::with_capacity(iters);
    let mut recovery_us = Vec::with_capacity(iters);

    for step in 0..iters {
        let next = edit_rule(&core_init, "c", step);
        let t = Instant::now();
        let rep = db.update_overlay(&core_p, next);
        leaf_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
        assert!(rep.invalidated_dependents.is_empty());
    }
    for step in 0..iters {
        let next = edit_rule(&app_init, "a", step);
        let t = Instant::now();
        let rep = db.update_overlay(&app_p, next);
        app_leaf_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
        assert!(rep.invalidated_dependents.is_empty());
    }
    for step in 0..iters {
        let src = render_core(10 + step as u32 * 2, false, false, "", false);
        let t = Instant::now();
        let rep = db.update_overlay(&core_p, src);
        body_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
        assert!(rep.invalidated_dependents.is_empty());
    }
    for step in 0..iters {
        let src = render_core(11, false, step % 2 == 0, "", false);
        let t = Instant::now();
        let rep = db.update_overlay(&core_p, src);
        used_sig_us.push(t.elapsed().as_micros() as u64);
        if step > 0 {
            assert!(rep.invalidated_dependents.contains(&"math".to_owned()));
        }
    }
    for step in 0..iters {
        let src = render_core(11, step % 2 == 0, false, "", false);
        let t = Instant::now();
        let rep = db.update_overlay(&core_p, src);
        field_add_us.push(t.elapsed().as_micros() as u64);
        if step > 0 {
            assert!(rep.invalidated_dependents.contains(&"engine".to_owned()));
            assert!(!rep.invalidated_dependents.contains(&"math".to_owned()));
        }
    }
    let (trivia_grow_us, trivia_grow_skipped) = {
        let src = render_core(11, false, false, "n0", false);
        let t = Instant::now();
        let rep = db.update_overlay(&core_p, src);
        (
            t.elapsed().as_micros() as u64,
            usize::from(rep.file_report.check_skipped),
        )
    };
    for step in 1..=iters {
        let src = render_core(11, false, false, &format!("n{}", step % 10), false);
        let t = Instant::now();
        let rep = db.update_overlay(&core_p, src);
        trivia_same_us.push(t.elapsed().as_micros() as u64);
        assert!(rep.file_report.check_skipped);
    }
    for step in 0..iters {
        let _ = db.update_overlay(&core_p, render_core(11, false, false, "", true));
        let good = render_core(13 + step as u32 * 2, false, false, "", false);
        let t = Instant::now();
        let rep = db.update_overlay(&core_p, good);
        recovery_us.push(t.elapsed().as_micros() as u64);
        assert!(db.verified_mir(rep.file).is_some());
    }
    let rss_end = current_rss_bytes();
    println!(
        "multipkg_1m total_lines={total_lines} cold_ms={cold_ms:.2} rss_cold_bytes={rss_cold} rss_end_bytes={rss_end} trivia_grow_us={trivia_grow_us} trivia_grow_skipped={trivia_grow_skipped} p50,p95,max_us core_leaf={:?} app_leaf={:?} body={:?} used_sig={:?} field_add={:?} trivia_same={:?} recovery={:?}",
        percentiles(leaf_us),
        percentiles(app_leaf_us),
        percentiles(body_us),
        percentiles(used_sig_us),
        percentiles(field_add_us),
        percentiles(trivia_same_us),
        percentiles(recovery_us),
    );
}
