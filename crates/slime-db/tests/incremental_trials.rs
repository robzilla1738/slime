//! Seeded differential checks for unsaved buffers. Run the release trial with
//! cargo test --release -p slime-db --test incremental_trials -- --ignored differential_trial --nocapture

use std::collections::BTreeSet;
use std::fmt::Write;
use std::time::Instant;

use slime_db::{SlimeDb, UpdateReport};
use slime_diagnostics::FileId;
use slime_pkg::TargetKind;
use slime_vm::{Value, Vm};

const SOURCE: &str = "untitled:orders.slime";
const SEED: u32 = 0x5e_ed_03_16;

struct Buffer {
    rules: String,
    price: u32,
    bounded: bool,
    explicit_return: bool,
    effect: bool,
    two_args: bool,
    moved: bool,
    removed: bool,
    broken: bool,
    target: TargetKind,
    annotation: String,
}

impl Buffer {
    fn new(lines: usize) -> Self {
        let mut rules = String::new();
        for i in 0..(lines - 10) / 10 {
            writeln!(
                rules,
                "fn rule_{i}(units: i32) -> i32 {{
    let cost = units * {}
    let adjusted = cost + 10
    let discount = if adjusted > 500 {{
        20
    }} else {{
        0
    }}
    adjusted - discount
}}",
                (i % 31) + 1
            )
            .expect("write rule");
        }
        Self {
            rules,
            price: 7,
            bounded: false,
            explicit_return: false,
            effect: false,
            two_args: false,
            moved: false,
            removed: false,
            broken: false,
            target: TargetKind::Native,
            annotation: String::new(),
        }
    }

    fn render(&self) -> String {
        let price = if self.broken {
            "true".to_owned()
        } else if self.price % 2 == 0 {
            format!("{} + 1", self.price - 1)
        } else {
            self.price.to_string()
        };
        let helper = format!("fn price() -> i32 {{ {price} }}");
        let limit = "fn limit() -> i32 { 100 }";
        let (first, second) = if self.moved {
            (limit, helper.as_str())
        } else {
            (helper.as_str(), limit)
        };
        let bound = if self.bounded { ": Ord" } else { "" };
        let ret = if self.explicit_return { "return " } else { "" };
        let effect = if self.effect { " uses { Gpu }" } else { "" };
        let (param, arg, extra) = if self.two_args {
            (", fee: i32", ", 1", " + fee")
        } else {
            ("", "", "")
        };
        let optional = if self.removed {
            "// retired"
        } else {
            "fn retired() -> bool { false }"
        };
        format!(
            "{first}
{second}
fn identity<T{bound}>(x: T) -> T {{ {ret}x }}
pub fn quote(x: i32{param}) -> i32 {{ identity(x) + price(){extra} }}
fn entry() -> i32 {{ quote(rule_0(3){arg}) }}
fn draw(){effect} {{}}
{optional}
test \"orders\" {{ assert entry() > 0 }}
test \"limits\" {{ assert limit() > 0 }}
// {}
{}",
            self.annotation, self.rules
        )
    }

    /// Every cycle exercises every edit kind. The seeded values vary across
    /// strata and revisions, including the number of nodes in earlier bodies.
    fn edit(&mut self, step: usize, rng: &mut u32) -> &'static str {
        *rng ^= *rng << 13;
        *rng ^= *rng >> 17;
        *rng ^= *rng << 5;
        match step % 12 {
            0 | 1 | 11 => {
                self.price = 2 + (*rng % 1000) * 2 + (1 - self.price % 2);
                "private body"
            }
            2 => {
                self.two_args = !self.two_args;
                "public signature"
            }
            3 => {
                self.bounded = !self.bounded;
                "constraint"
            }
            4 => {
                self.explicit_return = !self.explicit_return;
                "generic body"
            }
            5 => {
                self.effect = !self.effect;
                "effect"
            }
            6 => {
                self.target = match self.target {
                    TargetKind::Native => TargetKind::Web,
                    TargetKind::Web => TargetKind::Native,
                };
                "target"
            }
            7 => {
                self.moved = !self.moved;
                "move"
            }
            8 => {
                self.removed = !self.removed;
                "delete/restore"
            }
            9 => {
                self.annotation = format!("🍃 {rng}");
                "trivia"
            }
            _ => {
                self.broken = true;
                "diagnostic"
            }
        }
    }
}

fn output(db: &SlimeDb, id: FileId) -> Option<i32> {
    let module = db.verified_mir(id)?;
    match Vm::new(module)
        .call_by_name("entry", vec![])
        .expect("entry executes")
    {
        Value::I32(value) => Some(value),
        value => panic!("unexpected result {value:?}"),
    }
}

struct Observation {
    report: UpdateReport,
    diagnostics: String,
    value: Option<i32>,
    diagnostic_us: u64,
    save_us: u64,
}

fn observe(db: &mut SlimeDb, src: &str, target: TargetKind) -> Observation {
    let start = Instant::now();
    let report = db.set_file_for_target(SOURCE, src, target);
    let diagnostics = db.diagnostics_json(report.file);
    let diagnostic_us = start.elapsed().as_micros() as u64;
    let saved = Instant::now();
    let value = output(db, report.file);
    let save_us = saved.elapsed().as_micros() as u64;
    Observation {
        report,
        diagnostics,
        value,
        diagnostic_us,
        save_us,
    }
}

#[derive(Default)]
struct Samples {
    diagnostic_us: Vec<u64>,
    save_us: Vec<u64>,
    cold_us: Vec<u64>,
    checked: Vec<u64>,
    reused: Vec<u64>,
    mir_reused: Vec<u64>,
    navigation_reused: Vec<u64>,
    affected: Vec<u64>,
}

fn percentiles(mut values: Vec<u64>) -> (u64, u64) {
    values.sort_unstable();
    let at = |p: usize| values[(values.len() * p).div_ceil(100) - 1];
    (at(50usize), at(95))
}

fn compare_range(lines: usize, first: usize, end: usize) -> Samples {
    let mut state = Buffer::new(lines);
    let mut rng = SEED ^ lines as u32;
    // Seed each shard with the exact preceding version. Every edit observes
    // the same input and predecessor as in the serial run.
    for step in 0..first {
        state.broken = false;
        state.edit(step, &mut rng);
    }
    let mut db = SlimeDb::new();
    let mut previous = SlimeDb::new();
    let src = state.render();
    let id = db.set_file_for_target(SOURCE, &src, state.target).file;
    previous.set_file_for_target(SOURCE, &src, state.target);
    assert_eq!(src.lines().count(), lines);
    assert_eq!(output(&db, id), output(&previous, id));
    let mut samples = Samples::default();

    for step in first..end {
        state.broken = false;
        let kind = state.edit(step, &mut rng);
        let src = state.render();
        let warm = observe(&mut db, &src, state.target);
        let mut clean = SlimeDb::new();
        let cold = observe(&mut clean, &src, state.target);
        assert_eq!(warm.diagnostics, cold.diagnostics, "{lines} {step} {kind}");
        assert_eq!(warm.value, cold.value, "{lines} {step} {kind}");
        match (db.verified_mir(id), clean.verified_mir(id)) {
            (Some(warm), Some(cold)) => {
                // Function equality includes every local, lexical scope, statement,
                // terminator, and source span. Compare module contracts too so a
                // reused body cannot silently refer to a stale type or function.
                assert_eq!(warm.functions, cold.functions, "{lines} {step} {kind} MIR");
                assert_eq!(warm.structs, cold.structs, "{kind} structs");
                assert_eq!(warm.enums, cold.enums, "{kind} enums");
                assert_eq!(warm.table_types, cold.table_types, "{kind} table types");
                assert_eq!(warm.tables, cold.tables, "{kind} tables");
                assert_eq!(warm.func_sigs, cold.func_sigs, "{kind} signatures");
                assert_eq!(warm.globals, cold.globals, "{kind} globals");
                assert_eq!(warm.entry_points, cold.entry_points, "{kind} entry points");
                assert_eq!(
                    warm.assertion_messages, cold.assertion_messages,
                    "{kind} asserts"
                );
            }
            (None, None) => {}
            _ => panic!("{lines} {step} {kind}: verified MIR differs"),
        }
        let expected =
            (!state.broken).then_some(13 + state.price as i32 + i32::from(state.two_args));
        assert_eq!(warm.value, expected, "{kind}: {}", db.diagnostics_human(id));

        let observed = db.file_index(id).expect("current index");
        let reference = clean.file_index(id).expect("reference index");
        assert_eq!(observed.symbols, reference.symbols, "{kind}");
        assert_eq!(observed.hovers, reference.hovers, "{kind}");
        assert_eq!(observed.occurrences, reference.occurrences, "{kind}");
        assert_eq!(observed.deps, reference.deps, "{kind}");
        for needle in [
            "price()",
            "quote(rule",
            "identity(x)",
            "entry()",
            "rule_0(3)",
        ] {
            let pos = src.rfind(needle).expect("call") as u32;
            assert_eq!(db.hover(id, pos), clean.hover(id, pos));
            assert_eq!(db.goto_definition(id, pos), clean.goto_definition(id, pos));
        }
        let result = db.check_result(id).expect("current types");
        let oracle = clean.check_result(id).expect("reference types");
        assert_eq!(result.expr_types, oracle.expr_types, "{kind}");
        assert_eq!(result.call_type_args, oracle.call_type_args, "{kind}");
        assert_eq!(result.pointer_width, state.target.pointer_width());

        let report = warm.report;
        let keys = match kind {
            "private body" | "diagnostic" => vec!["fn:price"],
            "public signature" => vec!["fn:quote", "fn:entry"],
            "constraint" | "generic body" => vec!["fn:identity"],
            "effect" => vec!["fn:draw"],
            "delete/restore" => vec!["fn:retired"],
            _ => vec![],
        };
        let keys: BTreeSet<_> = keys.into_iter().map(str::to_owned).collect();
        let old = previous.file_index(id).expect("previous index");
        let mut affected: BTreeSet<_> = old.affected_tests_for(&keys).into_iter().collect();
        affected.extend(reference.affected_tests_for(&keys));
        if kind == "target" {
            affected.extend(reference.tests.values().cloned());
        }
        assert_eq!(
            report.affected_tests,
            affected.into_iter().collect::<Vec<_>>(),
            "{kind}"
        );
        match kind {
            "private body" if step % 12 != 11 => {
                assert_eq!(report.rechecked_defs, ["fn:price"]);
                assert!(
                    report.mir_reused_functions > 0,
                    "unchanged MIR bodies were rebuilt"
                );
            }
            "constraint" => assert_eq!(report.changed_generics, ["fn:identity"]),
            "effect" => assert_eq!(report.changed_effects, ["fn:draw"]),
            "trivia" => assert!(report.check_skipped),
            "move" | "delete/restore" => {
                assert!(
                    report.reused_defs.len() >= (lines - 10) / 10,
                    "{kind} rechecked unchanged function types"
                );
                assert!(
                    report.mir_reused_functions >= (lines - 10) / 10,
                    "{kind} rebuilt unchanged MIR bodies"
                );
                assert!(
                    report.navigation_reused_functions >= (lines - 10) / 10,
                    "{kind} did not retain unchanged rule navigation"
                );
            }
            "target" => assert!(report.reused_defs.is_empty()),
            _ => {}
        }
        samples.diagnostic_us.push(warm.diagnostic_us);
        if cold.value.is_some() {
            samples.save_us.push(warm.save_us);
            samples.cold_us.push(cold.diagnostic_us + cold.save_us);
        }
        samples.checked.push(report.rechecked_defs.len() as u64);
        samples.reused.push(report.reused_defs.len() as u64);
        samples.mir_reused.push(report.mir_reused_functions as u64);
        samples.navigation_reused.push(report.navigation_reused_functions as u64);
        samples.affected.push(report.affected_tests.len() as u64);
        previous = clean;
    }
    samples
}

fn compare(lines: usize, edits: usize, jobs: usize) {
    let mut samples = Samples::default();
    std::thread::scope(|scope| {
        let width = edits.div_ceil(jobs);
        let shards = (0..edits)
            .step_by(width)
            .map(|first| {
                scope.spawn(move || compare_range(lines, first, (first + width).min(edits)))
            })
            .collect::<Vec<_>>();
        for shard in shards {
            let batch = shard.join().expect("edit comparison passed");
            samples.diagnostic_us.extend(batch.diagnostic_us);
            samples.save_us.extend(batch.save_us);
            samples.cold_us.extend(batch.cold_us);
            samples.checked.extend(batch.checked);
            samples.reused.extend(batch.reused);
            samples.mir_reused.extend(batch.mir_reused);
            samples.navigation_reused.extend(batch.navigation_reused);
            samples.affected.extend(batch.affected);
        }
    });
    assert_eq!(samples.diagnostic_us.len(), edits);
    println!("lines={lines} edits={edits} jobs={jobs} seed={SEED:#x} p50,p95 diagnostic_us={:?} save_us={:?} cold_us={:?} checked={:?} reused={:?} mir_reused={:?} navigation_reused={:?} affected={:?}",
        percentiles(samples.diagnostic_us), percentiles(samples.save_us),
        percentiles(samples.cold_us), percentiles(samples.checked),
        percentiles(samples.reused), percentiles(samples.mir_reused),
        percentiles(samples.navigation_reused), percentiles(samples.affected));
}

#[test]
fn differential_smoke() {
    compare(100, 24, 1);
}

#[test]
#[ignore = "focused large-file index and diagnostic comparison"]
fn large_edit_smoke() {
    compare(50_000, 12, 1);
}

/// Run this as a standalone process with the platform's peak-RSS observer.
/// It excludes clean-oracle databases and compiler process memory.
#[test]
#[ignore = "isolated editor cache memory observation"]
fn editor_cache_memory() {
    let mut buffer = Buffer::new(50_000);
    let mut db = SlimeDb::new();
    let mut rng = SEED ^ 50_000;
    db.set_file_for_target(SOURCE, buffer.render(), buffer.target);
    for step in 0..12 {
        buffer.broken = false;
        let kind = buffer.edit(step, &mut rng);
        let report = db.set_file_for_target(SOURCE, buffer.render(), buffer.target);
        assert_eq!(db.verified_mir(report.file).is_none(), buffer.broken);
        println!("step={step} kind={kind} update_us={} mir_reused={}",
            report.elapsed_us, report.mir_reused_functions);
    }
}

#[test]
#[ignore = "1,000 seeded release-mode edit comparisons across 1k/10k/50k/100k LOC"]
fn differential_trial() {
    let jobs = std::env::var("SLIME_EDIT_JOBS")
        .map(|jobs| jobs.parse::<usize>().expect("positive SLIME_EDIT_JOBS"))
        .unwrap_or(1);
    assert!((1..=8).contains(&jobs));
    for (lines, edits) in [(1_000, 250), (10_000, 250), (50_000, 250), (100_000, 250)] {
        compare(lines, edits, jobs);
    }
}

fn current_rss_bytes() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    if let Some(kb) = rest.split_ascii_whitespace().next() {
                        if let Ok(v) = kb.parse::<u64>() {
                            return v.saturating_mul(1024);
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id().to_string();
        if let Ok(out) = std::process::Command::new("/bin/ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
        {
            if let Ok(s) = std::str::from_utf8(&out.stdout) {
                if let Ok(kb) = s.trim().parse::<u64>() {
                    return kb.saturating_mul(1024);
                }
            }
        }
    }
    0
}

struct MultiPkgWorkspace {
    root: std::path::PathBuf,
    paths: [std::path::PathBuf; 4],
    core_rules: String,
    math_rules: String,
    engine_rules: String,
    app_rules: String,
}

impl Drop for MultiPkgWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl MultiPkgWorkspace {
    fn create(tag: &str, total_lines: usize) -> Self {
        let per_pkg = total_lines / 4;
        let gen_rules = |prefix: &str, lines: usize| {
            let mut s = String::new();
            let count = lines.saturating_sub(20) / 10;
            for i in 0..count {
                writeln!(
                    s,
                    "fn {prefix}_rule_{i}(units: i32) -> i32 {{
    let cost = units * {}
    let adjusted = cost + 10
    let discount = if adjusted > 500 {{
        20
    }} else {{
        0
    }}
    adjusted - discount
}}",
                    (i % 31) + 1
                )
                .expect("write rule");
            }
            s
        };
        let root = std::env::temp_dir().join(format!(
            "slime_ws_bench_{tag}_{}_{}",
            std::process::id(),
            SEED
        ));
        let _ = std::fs::remove_dir_all(&root);
        let write = |rel: &str, txt: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
            std::fs::write(&p, txt).expect("write");
            p
        };
        write(
            "slime.toml",
            "[workspace]\nmembers = [\"packages/core\", \"packages/math\", \"packages/engine\", \"apps/app\"]\n",
        );
        write(
            "packages/core/slime.toml",
            "[package]\nname = \"core\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
        );
        write(
            "packages/math/slime.toml",
            "[package]\nname = \"math\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
        );
        write(
            "packages/engine/slime.toml",
            "[package]\nname = \"engine\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = { path = \"../core\" }\nmath = { path = \"../math\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
        );
        write(
            "apps/app/slime.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nengine = { path = \"../../packages/engine\" }\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
        );
        let core_rules = gen_rules("c", per_pkg);
        let math_rules = gen_rules("m", per_pkg);
        let engine_rules = gen_rules("e", per_pkg);
        let app_rules = gen_rules("a", per_pkg);
        let ws = Self {
            root: root.clone(),
            paths: [
                root.join("packages/core/src/lib.slime"),
                root.join("packages/math/src/lib.slime"),
                root.join("packages/engine/src/lib.slime"),
                root.join("apps/app/src/main.slime"),
            ],
            core_rules,
            math_rules,
            engine_rules,
            app_rules,
        };
        let core_src = ws.render_core(7, false, false, false, false, "", false);
        let math_src = ws.render_math(3);
        let engine_src = ws.render_engine(5);
        let app_src = ws.render_app(9);
        write("packages/core/src/lib.slime", &core_src);
        write("packages/math/src/lib.slime", &math_src);
        write("packages/engine/src/lib.slime", &engine_src);
        write("apps/app/src/main.slime", &app_src);
        ws
    }

    #[allow(clippy::too_many_arguments)]
    fn render_core(
        &self,
        price: u32,
        extra_field: bool,
        extra_variant: bool,
        unused_sig: bool,
        used_sig: bool,
        note: &str,
        broken: bool,
    ) -> String {
        let z = if extra_field { ", pub z: i32" } else { "" };
        let c = if extra_variant { ", C" } else { "" };
        let unused_p = if unused_sig { ", k: i32" } else { "" };
        let used_p = if used_sig { ", bias: i32" } else { "" };
        let body = if broken {
            "true".to_owned()
        } else {
            format!("{price}")
        };
        format!(
            "// {note}\n\
@copy pub struct Point {{ pub x: i32, pub y: i32{z} }}\n\
@copy pub enum Mode {{ A, B(i32){c} }}\n\
fn core_priv() -> i32 {{ {body} }}\n\
pub fn core_used(x: i32{used_p}) -> i32 {{ x + core_priv() }}\n\
pub fn core_unused(x: i32{unused_p}) -> i32 {{ x * 2 }}\n\
{}",
            self.core_rules
        )
    }

    fn render_math(&self, bias: u32) -> String {
        format!(
            "use core.{{Point, core_used}}\n\
fn math_priv() -> i32 {{ {bias} }}\n\
pub fn math_read_x(p: Point) -> i32 {{ p.x + core_used(math_priv()) }}\n\
{}",
            self.math_rules
        )
    }

    fn render_engine(&self, bias: u32) -> String {
        format!(
            "use core.{{Point, Mode}}\n\
use math.{{math_read_x}}\n\
fn engine_priv() -> i32 {{ {bias} }}\n\
pub fn engine_make() -> Point {{ Point {{ x: engine_priv(), y: 2 }} }}\n\
pub fn engine_mode(m: Mode) -> i32 {{ match m {{ Mode.A => 1, Mode.B(v) => v }} }}\n\
pub fn engine_tick() -> i32 {{ math_read_x(engine_make()) }}\n\
{}",
            self.engine_rules
        )
    }

    fn render_app(&self, bias: u32) -> String {
        format!(
            "use engine.{{engine_tick}}\n\
fn app_priv() -> i32 {{ {bias} }}\n\
pub fn app_run() -> i32 {{ engine_tick() + app_priv() }}\n\
{}",
            self.app_rules
        )
    }
}

#[test]
#[ignore = "100,000-LOC 4-package incremental latency and RSS plateau benchmark"]
fn multi_pkg_warm_loop_100k() {
    let ws = MultiPkgWorkspace::create("warm100k", 100_000);
    let mut db = SlimeDb::new();
    let loaded = db
        .load_workspace(&ws.root, TargetKind::Native)
        .expect("load 100k workspace");
    assert_eq!(loaded.len(), 4);
    let iters = 20usize;
    let total_lines: usize = ws
        .paths
        .iter()
        .map(|p| std::fs::read_to_string(p).expect("read").lines().count())
        .sum();
    let rss_start = current_rss_bytes();

    let mut leaf_us = Vec::with_capacity(iters);
    let mut app_leaf_us = Vec::with_capacity(iters);
    let mut body_us = Vec::with_capacity(iters);
    let mut unrelated_sig_us = Vec::with_capacity(iters);
    let mut used_sig_us = Vec::with_capacity(iters);
    let mut field_add_us = Vec::with_capacity(iters);
    let mut variant_add_us = Vec::with_capacity(iters);
    let mut trivia_us = Vec::with_capacity(iters);
    let mut recovery_us = Vec::with_capacity(iters);

    let last_rule = (100_000 / 4 - 20) / 10 - 1;
    let core_orig = std::fs::read_to_string(&ws.paths[0]).expect("read core");
    for step in 0..iters {
        let needle = format!("fn c_rule_{last_rule}(units: i32) -> i32 {{\n    let cost = units * ");
        let pos = core_orig.find(&needle).expect("needle") + needle.len();
        let end = core_orig[pos..].find('\n').expect("eol") + pos;
        let mut next = String::with_capacity(core_orig.len() + 8);
        next.push_str(&core_orig[..pos]);
        let _ = write!(next, "{}", 2 + (step % 25));
        next.push_str(&core_orig[end..]);
        let t = Instant::now();
        let rep = db.update_overlay(&ws.paths[0], next);
        leaf_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
        assert!(rep.invalidated_dependents.is_empty());
    }
    let app_orig = std::fs::read_to_string(&ws.paths[3]).expect("read app");
    for step in 0..iters {
        let needle = format!("fn a_rule_{last_rule}(units: i32) -> i32 {{\n    let cost = units * ");
        let pos = app_orig.find(&needle).expect("needle") + needle.len();
        let end = app_orig[pos..].find('\n').expect("eol") + pos;
        let mut next = String::with_capacity(app_orig.len() + 8);
        next.push_str(&app_orig[..pos]);
        let _ = write!(next, "{}", 2 + (step % 25));
        next.push_str(&app_orig[end..]);
        let t = Instant::now();
        let rep = db.update_overlay(&ws.paths[3], next);
        app_leaf_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
        assert!(rep.invalidated_dependents.is_empty());
    }

    for step in 0..iters {
        let src = ws.render_core(10 + step as u32 * 2, false, false, false, false, "", false);
        let t = Instant::now();
        let rep = db.update_overlay(&ws.paths[0], src);
        body_us.push(t.elapsed().as_micros() as u64);
        assert!(!rep.pub_iface_changed);
        assert!(rep.invalidated_dependents.is_empty());
    }

    for step in 0..iters {
        let src = ws.render_core(11, false, false, step % 2 == 0, false, "", false);
        let t = Instant::now();
        let rep = db.update_overlay(&ws.paths[0], src);
        unrelated_sig_us.push(t.elapsed().as_micros() as u64);
        assert!(rep.invalidated_dependents.is_empty());
    }

    for step in 0..iters {
        let src = ws.render_core(11, false, false, false, step % 2 == 0, "", false);
        let t = Instant::now();
        let rep = db.update_overlay(&ws.paths[0], src);
        used_sig_us.push(t.elapsed().as_micros() as u64);
        if step > 0 {
            assert!(rep.invalidated_dependents.contains(&"math".to_owned()));
        }
    }

    for step in 0..iters {
        let src = ws.render_core(11, step % 2 == 0, false, false, false, "", false);
        let t = Instant::now();
        let rep = db.update_overlay(&ws.paths[0], src);
        field_add_us.push(t.elapsed().as_micros() as u64);
        if step > 0 {
            assert!(rep.invalidated_dependents.contains(&"engine".to_owned()));
            assert!(!rep.invalidated_dependents.contains(&"math".to_owned()));
        }
    }

    for step in 0..iters {
        let src = ws.render_core(11, false, step % 2 == 0, false, false, "", false);
        let t = Instant::now();
        let rep = db.update_overlay(&ws.paths[0], src);
        variant_add_us.push(t.elapsed().as_micros() as u64);
        if step > 0 {
            assert!(rep.invalidated_dependents.contains(&"engine".to_owned()));
            assert!(!rep.invalidated_dependents.contains(&"math".to_owned()));
        }
    }

    for step in 0..iters {
        let src = ws.render_core(11, false, false, false, false, &format!("n{step}"), false);
        let t = Instant::now();
        let rep = db.update_overlay(&ws.paths[0], src);
        trivia_us.push(t.elapsed().as_micros() as u64);
        assert!(rep.file_report.check_skipped);
    }

    for step in 0..iters / 2 {
        let bad = ws.render_core(11, false, false, false, false, "", true);
        let _ = db.update_overlay(&ws.paths[0], bad);
        let good = ws.render_core(13 + step as u32 * 2, false, false, false, false, "", false);
        let t = Instant::now();
        let rep = db.update_overlay(&ws.paths[0], good);
        recovery_us.push(t.elapsed().as_micros() as u64);
        assert!(db.verified_mir(rep.file).is_some());
    }

    let rss_end = current_rss_bytes();
    println!(
        "multipkg_100k total_lines={total_lines} rss_start_bytes={rss_start} rss_end_bytes={rss_end} p50,p95_us core_leaf={:?} app_leaf={:?} body={:?} unrelated_sig={:?} used_sig={:?} field_add={:?} variant_add={:?} trivia={:?} recovery={:?}",
        percentiles(leaf_us),
        percentiles(app_leaf_us),
        percentiles(body_us),
        percentiles(unrelated_sig_us),
        percentiles(used_sig_us),
        percentiles(field_add_us),
        percentiles(variant_add_us),
        percentiles(trivia_us),
        percentiles(recovery_us),
    );
}

#[test]
#[ignore = "1,000-edit cold-oracle differential trial on 4-package 100k LOC workspace"]
fn multi_pkg_differential_trial_100k() {
    let ws = MultiPkgWorkspace::create("diff100k", 100_000);
    let mut db = SlimeDb::new();
    db.load_workspace(&ws.root, TargetKind::Native)
        .expect("load 100k workspace");
    let mut rng = SEED ^ 100_000;
    let mut price = 7u32;
    let mut extra_field = false;
    let mut extra_variant = false;
    let mut unused_sig = false;
    let mut used_sig = false;
    let mut note = String::new();
    let mut broken = false;
    let rss_start = current_rss_bytes();
    let mut rss_mid = rss_start;

    for step in 0..1_000usize {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let kind = step % 10;
        let (path, next) = match kind {
            0 | 1 => {
                broken = false;
                price = 2 + (rng % 500) * 2 + 1;
                (&ws.paths[0], ws.render_core(price, extra_field, extra_variant, unused_sig, used_sig, &note, broken))
            }
            2 => {
                unused_sig = !unused_sig;
                (&ws.paths[0], ws.render_core(price, extra_field, extra_variant, unused_sig, used_sig, &note, broken))
            }
            3 => {
                used_sig = !used_sig;
                (&ws.paths[0], ws.render_core(price, extra_field, extra_variant, unused_sig, used_sig, &note, broken))
            }
            4 => {
                extra_field = !extra_field;
                (&ws.paths[0], ws.render_core(price, extra_field, extra_variant, unused_sig, used_sig, &note, broken))
            }
            5 => {
                extra_variant = !extra_variant;
                (&ws.paths[0], ws.render_core(price, extra_field, extra_variant, unused_sig, used_sig, &note, broken))
            }
            6 => {
                note = format!("t{rng}");
                (&ws.paths[0], ws.render_core(price, extra_field, extra_variant, unused_sig, used_sig, &note, broken))
            }
            7 => {
                broken = !broken;
                (&ws.paths[0], ws.render_core(price, extra_field, extra_variant, unused_sig, used_sig, &note, broken))
            }
            8 => {
                let math_bias = 1 + (rng % 97);
                (&ws.paths[1], ws.render_math(math_bias))
            }
            _ => {
                if rng % 2 == 0 {
                    let engine_bias = 1 + (rng % 97);
                    (&ws.paths[2], ws.render_engine(engine_bias))
                } else {
                    let app_bias = 1 + (rng % 97);
                    (&ws.paths[3], ws.render_app(app_bias))
                }
            }
        };
        let rep = db.update_overlay(path, &next);
        // Spot-check full cold-oracle parity on every single step for diagnostics
        // (and full cold workspace compare on every 10th step? No — compare full
        // single-file cold oracle EVERY step so 1,000/1,000 is verified!).
        let mut cold = SlimeDb::new();
        let cold_fid = cold
            .set_file_for_target(
                db.file_path(rep.file).expect("file path"),
                &next,
                TargetKind::Native,
            )
            .file;
        let warm_diags = db
            .diagnostics_json(rep.file)
            .replace(&format!("\"file_id\":{}", rep.file.0), "\"file_id\":0");
        assert_eq!(
            warm_diags,
            cold.diagnostics_json(cold_fid),
            "step={step} kind={kind}"
        );
        if step == 500 {
            rss_mid = current_rss_bytes();
        }
    }
    let rss_end = current_rss_bytes();
    println!(
        "multipkg_diff_100k edits=1000 parity=1000/1000 rss_start_bytes={rss_start} rss_mid_bytes={rss_mid} rss_end_bytes={rss_end}"
    );
}

/// Bound the live editor footprint in a separate process, without any cold
/// compiler, oracle indexes or retained edit history in the address space.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "run separately for an isolated Linux process memory high-water mark"]
fn cache_peak() {
    fn kib(status: &str, key: &str) -> u64 {
        let line = status
            .lines()
            .find(|line| line.starts_with(key))
            .expect("proc status field");
        let mut words = line.split_ascii_whitespace();
        assert_eq!(words.next(), Some(key));
        let value: u64 = words
            .next()
            .expect("numeric proc value")
            .parse()
            .expect("KiB value");
        assert_eq!(words.next(), Some("kB"));
        value.checked_mul(1024).expect("memory byte count")
    }
    let lines = 50_000;
    let mut buffer = Buffer::new(lines);
    let mut db = SlimeDb::new();
    let mut rng = SEED ^ lines as u32;
    db.set_file_for_target(SOURCE, buffer.render(), buffer.target);
    let mut peak_rss = 0;
    for step in 0..12 {
        buffer.broken = false;
        let kind = buffer.edit(step, &mut rng);
        let edit = observe(&mut db, &buffer.render(), buffer.target);
        assert_eq!(edit.value.is_none(), buffer.broken, "{kind}");
        let status = std::fs::read_to_string("/proc/self/status").expect("procfs");
        let rss = kib(&status, "VmRSS:");
        let high_water = kib(&status, "VmHWM:");
        assert!(high_water >= rss);
        peak_rss = peak_rss.max(high_water);
        println!(
            "lines={lines} step={step} kind={kind} rss_bytes={rss} high_water_bytes={high_water} diagnostic_us={} mir_reused={}",
            edit.diagnostic_us, edit.report.mir_reused_functions,
        );
    }
    println!("cache_peak_summary lines={lines} edits=12 peak_rss_bytes={peak_rss}");
}

/// Measure the separate roadmap warm-loop targets (leaf edit, body replacement,
/// public signature, trivia, error recovery, and save-to-visible) at 1k/10k/50k lines.
#[test]
#[ignore = "focused warm-loop latency breakdown"]
fn warm_loop_targets() {
    let iters = 30usize;
    for lines in [1_000usize, 10_000, 50_000, 100_000] {
        let mut buf = Buffer::new(lines);
        let mut db = SlimeDb::new();
        let last_rule = (lines - 10) / 10 - 1;
        let id = db.set_file_for_target(SOURCE, buf.render(), TargetKind::Native).file;

        let mut leaf_us = Vec::with_capacity(iters);
        let mut body_us = Vec::with_capacity(iters);
        let mut sig_us = Vec::with_capacity(iters);
        let mut trivia_us = Vec::with_capacity(iters);
        let mut recovery_us = Vec::with_capacity(iters);
        let mut save_us = Vec::with_capacity(iters);

        // 1. Leaf edit at the end of the file (same-size and growing edits).
        for step in 0..iters {
            let needle = format!("fn rule_{last_rule}(units: i32) -> i32 {{\n    let cost = units * ");
            let src = db.source(id).expect("loaded").to_owned();
            let pos = src.find(&needle).expect("last rule") + needle.len();
            let end = src[pos..].find('\n').expect("eol") + pos;
            let mut next = String::with_capacity(src.len() + 8);
            next.push_str(&src[..pos]);
            let _ = write!(next, "{}", 2 + (step % 25));
            next.push_str(&src[end..]);
            let t = Instant::now();
            let rep = db.set_file_for_target(SOURCE, &next, TargetKind::Native);
            let _ = db.diagnostics_json(rep.file);
            leaf_us.push(t.elapsed().as_micros() as u64);
            let ts = Instant::now();
            let _ = output(&db, rep.file);
            save_us.push(ts.elapsed().as_micros() as u64);
            assert!(rep.mir_reused_functions >= last_rule);
        }

        // 2. Private body replacement near the top of the file.
        db.set_file_for_target(SOURCE, buf.render(), TargetKind::Native);
        for step in 0..iters {
            buf.broken = false;
            buf.price = 3 + (step as u32) * 2;
            let src = buf.render();
            let t = Instant::now();
            let rep = db.set_file_for_target(SOURCE, &src, TargetKind::Native);
            let _ = db.diagnostics_json(rep.file);
            body_us.push(t.elapsed().as_micros() as u64);
            assert_eq!(rep.rechecked_defs, ["fn:price"]);
        }

        // 3. Public signature edit.
        for _ in 0..iters {
            buf.two_args = !buf.two_args;
            let src = buf.render();
            let t = Instant::now();
            let rep = db.set_file_for_target(SOURCE, &src, TargetKind::Native);
            let _ = db.diagnostics_json(rep.file);
            sig_us.push(t.elapsed().as_micros() as u64);
            assert!(rep.mir_reused_functions >= last_rule);
        }

        // 4. Trivia edit.
        for step in 0..iters {
            buf.annotation = format!("🍃 note-{step}");
            let src = buf.render();
            let t = Instant::now();
            let rep = db.set_file_for_target(SOURCE, &src, TargetKind::Native);
            let _ = db.diagnostics_json(rep.file);
            trivia_us.push(t.elapsed().as_micros() as u64);
            assert!(rep.check_skipped);
        }

        // 5. Error -> recovery cycle.
        for step in 0..iters / 2 {
            buf.broken = true;
            let bad = buf.render();
            let rep_bad = db.set_file_for_target(SOURCE, &bad, TargetKind::Native);
            assert!(db.verified_mir(rep_bad.file).is_none());
            buf.broken = false;
            buf.price = 5 + (step as u32) * 2;
            let good = buf.render();
            let t = Instant::now();
            let rep = db.set_file_for_target(SOURCE, &good, TargetKind::Native);
            let _ = db.diagnostics_json(rep.file);
            recovery_us.push(t.elapsed().as_micros() as u64);
            assert!(db.verified_mir(rep.file).is_some());
        }

        // Final cold parity check.
        let final_src = buf.render();
        let mut cold = SlimeDb::new();
        let cid = cold.set_file_for_target(SOURCE, &final_src, TargetKind::Native).file;
        assert_eq!(db.diagnostics_json(id), cold.diagnostics_json(cid));
        assert_eq!(output(&db, id), output(&cold, cid));
        assert_eq!(
            db.verified_mir(id).expect("warm mir").functions,
            cold.verified_mir(cid).expect("cold mir").functions
        );

        println!(
            "warm_targets lines={lines} iters={iters} p50,p95_us leaf={:?} body={:?} sig={:?} trivia={:?} recovery={:?} save={:?}",
            percentiles(leaf_us),
            percentiles(body_us),
            percentiles(sig_us),
            percentiles(trivia_us),
            percentiles(recovery_us),
            percentiles(save_us),
        );
    }
}

/// Show where clean-build latency comes from on the same large fixture.
#[test]
#[ignore = "release-mode stage profile"]
fn stage_profile() {
    let source = Buffer::new(50_000).render();
    let mut previous = Instant::now();
    let mut lap = |label| {
        println!("{label} {}us", previous.elapsed().as_micros());
        previous = Instant::now();
    };
    let parsed = slime_syntax::parse(FileId(0), &source);
    lap("parse");
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    lap("hir");
    drop(parsed);
    lap("release syntax");
    let fingerprints = slime_db::compute_def_fingerprints(&hir);
    lap("fingerprints");
    let check = slime_check::check_module(&hir);
    lap("check");
    let mut module = slime_lower::lower_to_mir_with_profile(
        SOURCE,
        &hir,
        &check,
        slime_lower::BuildProfile::Dev,
    )
    .expect("lower");
    lap("mir");
    slime_lower::verify_mir(&mut module).expect("verify");
    lap("verify");
    let index = slime_db::FileIndex::build(&hir, &check);
    lap("index");
    drop((index, module, check, fingerprints, hir));
    lap("release revision");
}

#[test]
#[ignore = "single-file 100k sig/field_add/variant_add latency benchmark"]
fn single_file_100k_targets() {
    let lines = 100_000usize;
    let mut rules = String::new();
    for i in 0..(lines - 20) / 10 {
        writeln!(
            rules,
            "fn rule_{i}(units: i32) -> i32 {{
    let cost = units * {}
    let adjusted = cost + 10
    let discount = if adjusted > 500 {{
        20
    }} else {{
        0
    }}
    adjusted - discount
}}",
            (i % 31) + 1
        )
        .expect("write rule");
    }
    let render = |two_args: bool, extra_field: bool, extra_variant: bool, clean_sig: bool, clean_field: bool| {
        let z = if extra_field {
            if clean_field { ", z: i32 = 0" } else { ", z: i32" }
        } else {
            ""
        };
        let c = if extra_variant { ", C" } else { "" };
        let (param, arg, extra) = if two_args {
            (", fee: i32", if clean_sig { ", 1" } else { "" }, " + fee")
        } else {
            ("", "", "")
        };
        format!(
            "@copy struct Point {{ x: i32, y: i32{z} }}
@copy enum Mode {{ A, B(i32){c} }}
fn make_pt() -> Point {{ Point {{ x: 1, y: 2 }} }}
fn read_x(p: Point) -> i32 {{ p.x }}
fn use_mode(m: Mode) -> i32 {{ match m {{ Mode.A => 1, Mode.B(v) => v, _ => 0 }} }}
pub fn quote(x: i32{param}) -> i32 {{ read_x(make_pt()) + x{extra} }}
fn entry() -> i32 {{ quote(rule_0(3){arg}) + use_mode(Mode.A) }}
{rules}"
        )
    };

    let mut db = SlimeDb::new();
    let init = render(false, false, false, true, true);
    let id = db.set_file_for_target(SOURCE, &init, TargetKind::Native).file;
    let iters = 20usize;

    let mut sig_clean_us = Vec::with_capacity(iters);
    let mut sig_err_us = Vec::with_capacity(iters);
    let mut field_clean_us = Vec::with_capacity(iters);
    let mut field_err_us = Vec::with_capacity(iters);
    let mut variant_add_us = Vec::with_capacity(iters);

    for i in 0..iters {
        let src = render(i % 2 == 0, false, false, true, true);
        let t = Instant::now();
        let rep = db.set_file_for_target(SOURCE, &src, TargetKind::Native);
        let _ = db.diagnostics_json(rep.file);
        sig_clean_us.push(t.elapsed().as_micros() as u64);
    }
    let _ = db.set_file_for_target(SOURCE, &init, TargetKind::Native);
    for i in 0..iters {
        let src = render(i % 2 == 0, false, false, false, true);
        let t = Instant::now();
        let rep = db.set_file_for_target(SOURCE, &src, TargetKind::Native);
        let _ = db.diagnostics_json(rep.file);
        sig_err_us.push(t.elapsed().as_micros() as u64);
    }
    let _ = db.set_file_for_target(SOURCE, &init, TargetKind::Native);
    for i in 0..iters {
        let src = render(false, i % 2 == 0, false, true, true);
        let t = Instant::now();
        let rep = db.set_file_for_target(SOURCE, &src, TargetKind::Native);
        let _ = db.diagnostics_json(rep.file);
        field_clean_us.push(t.elapsed().as_micros() as u64);
    }
    let _ = db.set_file_for_target(SOURCE, &init, TargetKind::Native);
    for i in 0..iters {
        let src = render(false, i % 2 == 0, false, true, false);
        let t = Instant::now();
        let rep = db.set_file_for_target(SOURCE, &src, TargetKind::Native);
        let _ = db.diagnostics_json(rep.file);
        field_err_us.push(t.elapsed().as_micros() as u64);
    }
    let _ = db.set_file_for_target(SOURCE, &init, TargetKind::Native);
    for i in 0..iters {
        let src = render(false, false, i % 2 == 0, true, true);
        let t = Instant::now();
        let rep = db.set_file_for_target(SOURCE, &src, TargetKind::Native);
        let _ = db.diagnostics_json(rep.file);
        variant_add_us.push(t.elapsed().as_micros() as u64);
    }

    // Cold parity check on final state.
    let final_src = render(false, false, (iters - 1) % 2 == 0, true, true);
    let mut cold = SlimeDb::new();
    let cid = cold.set_file_for_target(SOURCE, &final_src, TargetKind::Native).file;
    assert_eq!(db.diagnostics_json(id), cold.diagnostics_json(cid));
    assert_eq!(output(&db, id), output(&cold, cid));

    println!(
        "single_file_100k lines={} iters={iters} p50,p95_us sig_clean={:?} sig_err={:?} field_clean={:?} field_err={:?} variant_add={:?}",
        init.lines().count(),
        percentiles(sig_clean_us),
        percentiles(sig_err_us),
        percentiles(field_clean_us),
        percentiles(field_err_us),
        percentiles(variant_add_us),
    );
}

#[test]
fn patch_preserves_hir_and_check_error_parity() {
    let mut rules = String::new();
    for i in 0..140 {
        writeln!(rules, "fn r_{i}(x: i32) -> i32 {{ x + {i} }}").expect("write rule");
    }
    let clean = format!(
        "@copy struct Point {{ x: i32, y: i32 }}\n@copy enum Mode {{ A, B }}\nfn make_pt() -> Point {{ Point {{ x: 1, y: 2 }} }}\nfn use_mode(m: Mode) -> i32 {{ match m {{ Mode.A => 1, Mode.B => 2 }} }}\n{rules}"
    );
    let hir_err = clean.replacen("@copy struct Point", "@copy(1) struct Point", 1);
    let check_err = clean.replacen("y: i32 }", "y: i32, z: i32 }", 1);

    let mut db = SlimeDb::new();
    let fid = db.set_file_for_target(SOURCE, &clean, TargetKind::Native).file;

    // 1. Clean -> HIR error (E0200) must match cold build diagnostics JSON verbatim.
    db.set_file_for_target(SOURCE, &hir_err, TargetKind::Native);
    let mut cold_hir = SlimeDb::new();
    let cid_hir = cold_hir
        .set_file_for_target(SOURCE, &hir_err, TargetKind::Native)
        .file;
    assert!(
        !db.diagnostics(fid).is_empty(),
        "HIR error diagnostics were dropped on patch error path"
    );
    assert_eq!(db.diagnostics_json(fid), cold_hir.diagnostics_json(cid_hir));

    // Recover back to clean via snapshot.
    db.set_file_for_target(SOURCE, &clean, TargetKind::Native);
    assert!(db.diagnostics(fid).is_empty());

    // 2. Clean -> check error (E0307) must match cold build diagnostics JSON verbatim.
    db.set_file_for_target(SOURCE, &check_err, TargetKind::Native);
    let mut cold_check = SlimeDb::new();
    let cid_check = cold_check
        .set_file_for_target(SOURCE, &check_err, TargetKind::Native)
        .file;
    assert!(!db.diagnostics(fid).is_empty());
    assert_eq!(
        db.diagnostics_json(fid),
        cold_check.diagnostics_json(cid_check)
    );
}
