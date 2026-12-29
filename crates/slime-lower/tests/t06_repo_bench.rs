//! Ticket T06 exit gate: >= 400-line nested-record repository/index Slime program
//! with zero handle/index workarounds, verified across VM/Cranelift/native LLVM (-O3)
//! and benchmarked against Rust `std::collections::HashMap`.

use std::collections::HashMap;
use std::process::Command;
use std::time::Instant;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_syntax::parse;
use slime_vm::{Value, Vm};

const REPO_SRC: &str = r#"
// --- Nested-record domain model (zero handle/index workarounds) ---

struct AuditEvent {
    actor: String,
    action: String,
    seq: i32,
    delta: i32,
}

struct Comment {
    id: i32,
    author: String,
    body: String,
    likes: i32,
    pinned: bool,
}

struct Revision {
    number: i32,
    author: String,
    summary: String,
    bytes: i32,
    checksum: i32,
}

struct Document {
    slug: String,
    title: String,
    owner_id: i32,
    status: i32,
    score: i32,
    tags: Set<String>,
    revisions: Vec<Revision>,
    comments: Vec<Comment>,
}

struct UserProfile {
    id: i32,
    handle: String,
    display: String,
    points: i32,
    active: bool,
    roles: Set<String>,
}

struct Team {
    name: String,
    lead_id: i32,
    budget: i32,
    members: Vec<i32>,
    docs: Map<String, Document>,
}

struct Repository {
    name: String,
    users: Map<i32, UserProfile>,
    teams: Map<String, Team>,
    slug_hits: Map<String, i32>,
    int_index: Map<i32, i32>,
    audit: Vec<AuditEvent>,
    next_comment_id: i32,
    total_revisions: i32,
}

fn new_repo(name: str) -> Repository {
    Repository {
        name: String.from(name),
        users: Map.new(),
        teams: Map.new(),
        slug_hits: Map.new(),
        int_index: Map.new(),
        audit: Vec.new(),
        next_comment_id: 1,
        total_revisions: 0,
    }
}

fn log_event(mut repo: Repository, actor: str, action: str, delta: i32) {
    let seq = repo.audit.len().to_i32() + 1
    repo.audit.push(AuditEvent {
        actor: String.from(actor),
        action: String.from(action),
        seq: seq,
        delta: delta,
    })
}

fn register_user(mut repo: Repository, id: i32, handle: str, display: str, role: str) {
    let mut profile = UserProfile {
        id: id,
        handle: String.from(handle),
        display: String.from(display),
        points: 10,
        active: true,
        roles: Set.new(),
    }
    let _ = profile.roles.insert(String.from(role))
    repo.users.insert(id, profile)
    log_event(mut repo, handle, "register_user", id)
}

fn award_user_points(mut repo: Repository, id: i32, delta: i32) -> i32 {
    match repo.users.get_mut(id) {
        Some(mut u) => {
            u.points += delta
            u.points
        }
        None => -1,
    }
}

fn grant_role(mut repo: Repository, id: i32, role: str) -> bool {
    match repo.users.get_mut(id) {
        Some(mut u) => {
            if u.roles.insert(String.from(role)) {
                u.points += 5
                true
            } else {
                false
            }
        }
        None => false,
    }
}

fn user_display_prefix(repo: Repository, id: i32, bytes: usize) -> str from repo {
    match repo.users.get(id) {
        Some(u) => {
            let s = u.display.as_str()
            if bytes <= s.len() { s[0usize..bytes] } else { s }
        }
        None => "",
    }
}

fn ensure_team(mut repo: Repository, name: str, lead_id: i32, budget: i32) {
    let t = repo.teams.entry(name).or_insert_with(|| Team {
        name: String.from(name),
        lead_id: lead_id,
        budget: budget,
        members: Vec.new(),
        docs: Map.new(),
    })
    if t.members.is_empty() {
        t.members.push(lead_id)
    }
}

fn add_team_member(mut repo: Repository, team_name: str, user_id: i32) -> bool {
    match repo.teams.get_mut(team_name) {
        Some(mut team) => {
            let exists = match team.members.find(|m| m == user_id) {
                Some(_) => true,
                None => false,
            }
            if !exists {
                team.members.push(user_id)
                true
            } else {
                false
            }
        }
        None => false,
    }
}

fn create_document(
    mut repo: Repository,
    team_name: str,
    slug: str,
    title: str,
    owner_id: i32,
    tag: str,
) {
    let mut doc = Document {
        slug: String.from(slug),
        title: String.from(title),
        owner_id: owner_id,
        status: 1,
        score: 0,
        tags: Set.new(),
        revisions: Vec.new(),
        comments: Vec.new(),
    }
    let _ = doc.tags.insert(String.from(tag))
    repo.teams[team_name].docs.insert(String.from(slug), doc)
    let hit = repo.slug_hits.entry(slug).or_insert(0)
    hit += 1
    log_event(mut repo, team_name, "create_doc", 1)
}

fn push_revision(
    mut repo: Repository,
    team_name: str,
    slug: str,
    author: str,
    summary: str,
    bytes: i32,
    checksum: i32,
) -> i32 {
    let rev_no = match repo.teams.get_mut(team_name) {
        Some(mut team) => match team.docs.get_mut(slug) {
            Some(mut doc) => {
                let n = doc.revisions.len().to_i32() + 1
                doc.revisions.push(Revision {
                    number: n,
                    author: String.from(author),
                    summary: String.from(summary),
                    bytes: bytes,
                    checksum: checksum,
                })
                doc.score += bytes / 10
                n
            }
            None => -1,
        },
        None => -1,
    }
    if rev_no > 0 {
        repo.total_revisions += 1
        let hit = repo.slug_hits.entry(slug).or_insert(0)
        hit += 1
        log_event(mut repo, author, "push_revision", bytes)
    }
    rev_no
}

fn add_comment(
    mut repo: Repository,
    team_name: str,
    slug: str,
    author: str,
    body: str,
    pinned: bool,
) -> i32 {
    let cid = repo.next_comment_id
    repo.next_comment_id += 1
    match repo.teams.get_mut(team_name) {
        Some(mut team) => match team.docs.get_mut(slug) {
            Some(mut doc) => {
                doc.comments.push(Comment {
                    id: cid,
                    author: String.from(author),
                    body: String.from(body),
                    likes: 1,
                    pinned: pinned,
                })
                doc.score += 3
                cid
            }
            None => -1,
        },
        None => -1,
    }
}

fn upvote_comment(
    mut repo: Repository,
    team_name: str,
    slug: str,
    comment_id: i32,
) -> i32 {
    match repo.teams.get_mut(team_name) {
        Some(mut team) => match team.docs.get_mut(slug) {
            Some(mut doc) => {
                let mut i = 0usize
                let n = doc.comments.len()
                while i < n {
                    let hit = match doc.comments.get_mut(i) {
                        Some(mut c) => {
                            if c.id == comment_id {
                                c.likes += 1
                                c.likes
                            } else {
                                -1
                            }
                        }
                        None => -1,
                    }
                    if hit >= 0 {
                        doc.score += 1
                        return hit
                    }
                    i += 1usize
                }
                -1
            }
            None => -1,
        },
        None => -1,
    }
}

fn tag_document(mut repo: Repository, team_name: str, slug: str, tag: str) -> bool {
    match repo.teams.get_mut(team_name) {
        Some(mut team) => match team.docs.get_mut(slug) {
            Some(mut doc) => {
                if doc.tags.insert(String.from(tag)) {
                    doc.score += 2
                    true
                } else {
                    false
                }
            }
            None => false,
        },
        None => false,
    }
}

fn publish_document(mut repo: Repository, team_name: str, slug: str) {
    repo.teams[team_name].docs[slug].status = 2
    repo.teams[team_name].docs[slug].score += 25
    let hit = repo.slug_hits.entry(slug).or_insert(0)
    hit += 1
    log_event(mut repo, team_name, "publish_doc", 25)
}

fn reorder_revisions_by_bytes(mut repo: Repository, team_name: str, slug: str) {
    match repo.teams.get_mut(team_name) {
        Some(mut team) => match team.docs.get_mut(slug) {
            Some(mut doc) => {
                doc.revisions.sort_by(|a, b| a.bytes < b.bytes)
            }
            None => {}
        },
        None => {}
    }
}

fn swap_comments(mut repo: Repository, team_name: str, slug: str, a: usize, b: usize) {
    match repo.teams.get_mut(team_name) {
        Some(mut team) => match team.docs.get_mut(slug) {
            Some(mut doc) => {
                doc.comments.swap(a, b)
            }
            None => {}
        },
        None => {}
    }
}

fn doc_revision_span_checksum(repo: Repository, team_name: str, slug: str) -> i32 {
    match repo.teams.get(team_name) {
        Some(team) => match team.docs.get(slug) {
            Some(doc) => {
                let first_b = match doc.revisions.first() {
                    Some(r) => r.bytes,
                    None => 0,
                }
                let last_b = match doc.revisions.last() {
                    Some(r) => r.bytes,
                    None => 0,
                }
                let big = match doc.revisions.find(|r| r.bytes >= 400) {
                    Some(r) => r.checksum,
                    None => 0,
                }
                let split_bonus = match doc.revisions.split_at(1usize) {
                    Some((left, right)) => left.len().to_i32() * 10 + right.len().to_i32(),
                    None => 0,
                }
                first_b + last_b + big + split_bonus
            }
            None => 0,
        },
        None => 0,
    }
}

fn team_score_summary(repo: Repository, team_name: str) -> i32 {
    match repo.teams.get(team_name) {
        Some(team) => {
            let mut sum = 0
            for _, doc in team.docs {
                sum += doc.score
                if doc.status == 2 {
                    sum += 100
                }
                sum += doc.tags.len().to_i32() * 7
            }
            sum + team.members.len().to_i32() * 3
        }
        None => 0,
    }
}

fn user_total_points(repo: Repository) -> i32 {
    let mut total = 0
    for _, u in repo.users {
        if u.active {
            total += u.points + u.roles.len().to_i32()
        }
    }
    total
}

fn audit_digest(repo: Repository) -> i32 {
    let mut acc = 17
    let mut i = 0usize
    let n = repo.audit.len()
    while i < n {
        match repo.audit.get(i) {
            Some(ev) => {
                acc = (acc.wrapping_mul(31).wrapping_add(ev.seq).wrapping_add(ev.delta)) & 0x00FF_FFFF
            }
            None => {}
        }
        i += 1usize
    }
    acc
}

fn seed_int_index(mut repo: Repository, count: i32) {
    let mut i = 0
    while i < count {
        repo.int_index.insert(i, i * 3 + 7)
        i += 1
    }
}

pub fn run_repository_workflow() -> i32 {
    let mut repo = new_repo("slime-core")
    register_user(mut repo, 1, "alice", "Alice A", "admin")
    register_user(mut repo, 2, "bob", "Bob B", "editor")
    register_user(mut repo, 3, "carol", "Carol C", "viewer")

    let _ = award_user_points(mut repo, 1, 40)
    let _ = award_user_points(mut repo, 2, 25)
    let _ = grant_role(mut repo, 2, "reviewer")
    let _ = grant_role(mut repo, 3, "reviewer")

    ensure_team(mut repo, "platform", 1, 5000)
    ensure_team(mut repo, "runtime", 2, 4200)
    let _ = add_team_member(mut repo, "platform", 2)
    let _ = add_team_member(mut repo, "platform", 3)
    let _ = add_team_member(mut repo, "runtime", 3)

    create_document(mut repo, "platform", "spec-v05", "Slime v0.5 Specification", 1, "core")
    create_document(mut repo, "platform", "abi-guide", "ABI & Memory Guide", 2, "abi")
    create_document(mut repo, "runtime", "gc-notes", "RAII & Drop Notes", 2, "memory")

    let _ = push_revision(mut repo, "platform", "spec-v05", "alice", "draft", 520, 11)
    let _ = push_revision(mut repo, "platform", "spec-v05", "bob", "views", 310, 22)
    let _ = push_revision(mut repo, "platform", "spec-v05", "carol", "polish", 840, 33)
    let _ = push_revision(mut repo, "platform", "abi-guide", "bob", "init", 200, 44)
    let _ = push_revision(mut repo, "runtime", "gc-notes", "carol", "audit", 450, 55)

    let c1 = add_comment(mut repo, "platform", "spec-v05", "bob", "looks crisp", true)
    let c2 = add_comment(mut repo, "platform", "spec-v05", "carol", "ship it", false)
    let _ = upvote_comment(mut repo, "platform", "spec-v05", c1)
    let _ = upvote_comment(mut repo, "platform", "spec-v05", c2)
    let _ = upvote_comment(mut repo, "platform", "spec-v05", c1)
    swap_comments(mut repo, "platform", "spec-v05", 0usize, 1usize)

    let _ = tag_document(mut repo, "platform", "spec-v05", "release")
    let _ = tag_document(mut repo, "platform", "spec-v05", "core")
    publish_document(mut repo, "platform", "spec-v05")
    reorder_revisions_by_bytes(mut repo, "platform", "spec-v05")

    let prefix_len = user_display_prefix(repo, 1, 5).len().to_i32()
    let rev_sig = doc_revision_span_checksum(repo, "platform", "spec-v05")
    let plat_sum = team_score_summary(repo, "platform")
    let rt_sum = team_score_summary(repo, "runtime")
    let users_sum = user_total_points(repo)
    let hits = repo.slug_hits["spec-v05"]
    let audit_sig = audit_digest(repo)

    seed_int_index(mut repo, 16)
    let idx_val = repo.int_index[11]

    prefix_len + rev_sig + plat_sum + rt_sum + users_sum + hits + idx_val + (audit_sig & 0x3FF) + repo.total_revisions
}

pub fn bench_map_lookup_i32(entries: i32, iters: i32) -> i64 {
    let mut m: Map<i32, i32> = Map.with_capacity(entries.to_usize())
    let mut i = 0
    while i < entries {
        m.insert(i, i * 3 + 7)
        i += 1
    }
    let mut sum = 0i64
    let mut k = 0
    let mut iter = 0
    let mask = entries - 1
    while iter < iters {
        sum += m[k].to_i64()
        k = (k + 131) & mask
        iter += 1
    }
    sum
}
"#;

fn compile(src: &str) -> slime_mir::Module {
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    let check = check_module_for_target(&hir, PointerWidth::W64);
    assert!(!check.diagnostics.has_errors(), "check: {:?}", check.diagnostics);
    let mut mir = lower_to_mir_with_profile("t06_repo", &hir, &check, BuildProfile::Release)
        .unwrap_or_else(|d| panic!("lower: {d:?}"));
    verify_mir(&mut mir).unwrap_or_else(|d| panic!("mir: {d:?}"));
    mir
}

#[test]
fn t06_repo_400loc_parity_and_native_lookup_benchmark() {
    let loc = REPO_SRC.lines().count();
    assert!(loc >= 400, "expected >= 400-line Slime repository program, got {loc}");

    let mir = compile(REPO_SRC);

    // 1. VM
    let mut vm = Vm::new(&mir);
    let Value::I32(vm_res) = vm.call_by_name("run_repository_workflow", vec![]).expect("vm repo") else {
        panic!("expected i32");
    };

    // 2. Cranelift JIT (`--jit-verify`)
    let mut session = LiveSession::new(
        mir.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("cranelift");
    assert_eq!(
        session.call_by_name("run_repository_workflow", vec![]).expect("jit repo"),
        Value::I32(vm_res)
    );

    // 3. Native LLVM -O3 parity + lookup latency benchmark vs Rust HashMap
    let entries: i32 = 4096;
    let iters: i32 = 2_000_000;
    let mut rust_map: HashMap<i32, i32> = HashMap::with_capacity(entries as usize);
    for i in 0..entries {
        rust_map.insert(i, i * 3 + 7);
    }
    let t0 = Instant::now();
    let mut rust_sum: i64 = 0;
    let mut k: i32 = 0;
    let mask = entries - 1;
    for _ in 0..iters {
        rust_sum += *rust_map.get(&k).expect("present") as i64;
        k = (k + 131) & mask;
    }
    let rust_ns = t0.elapsed().as_nanos() as f64 / iters as f64;

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let ir = emit_module(&mir, &opts).expect("emit native LLVM");
    let harness = format!(
        r#"
        #include <stdint.h>
        #include <stdio.h>
        #include <time.h>
#ifdef _WIN32
#include <windows.h>
#endif
        extern int32_t run_repository_workflow(void);
        extern int64_t bench_map_lookup_i32(int32_t entries, int32_t iters);
        static uint64_t now_ns(void) {{
#ifdef _WIN32
            LARGE_INTEGER freq, counter;
            QueryPerformanceFrequency(&freq);
            QueryPerformanceCounter(&counter);
            return (uint64_t)((double)counter.QuadPart * 1e9 / (double)freq.QuadPart);
#else
            struct timespec ts;
            clock_gettime(CLOCK_MONOTONIC, &ts);
            return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
#endif
        }}
        int main(void) {{
            int32_t r = run_repository_workflow();
            if (r != {vm_res}) {{
                fprintf(stderr, "repo mismatch: %d != %d\n", r, {vm_res});
                return 1;
            }}
            // Warm up, then measure pure lookup loop.
            volatile int64_t w = bench_map_lookup_i32({entries}, 200000);
            (void)w;
            uint64_t t0 = now_ns();
            int64_t s = bench_map_lookup_i32({entries}, {iters});
            uint64_t dt = now_ns() - t0;
            if (s != {rust_sum}LL) {{
                fprintf(stderr, "sum mismatch: %lld != %lld\n", (long long)s, (long long){rust_sum}LL);
                return 2;
            }}
            printf("%llu\n", (unsigned long long)dt);
            return 0;
        }}
        "#
    );
    let out_path = std::env::temp_dir().join(format!("slime_t06_repo_{}", std::process::id()));
    let bin = compile_native(&ir.llvm_ir, &out_path, &opts, Some(&harness)).expect("compile native");
    let run = Command::new(&bin.path).output().expect("run bench");
    let _ = std::fs::remove_file(&bin.path);
    assert!(
        run.status.success(),
        "repo bench failed: status={:?} stderr={}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
    let slime_total_ns: f64 = String::from_utf8_lossy(&run.stdout)
        .trim()
        .parse()
        .expect("parse ns");
    let slime_ns = slime_total_ns / iters as f64;
    let ratio = slime_ns / rust_ns;
    eprintln!(
        "T06_REPO_BENCH loc={loc} repo_checksum={vm_res} slime_ns={slime_ns:.3} rust_hashmap_ns={rust_ns:.3} ratio={ratio:.3}"
    );
}
