//! Local verdicts for fully discovered, deterministic VM tests.
//! Unknown operations stay executable. No source or test output is persisted.
use slime_mir::{FuncId, GlobalId, Module, Operand, Rvalue, Statement, Terminator, Type};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Seek, Write};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Full,
    Observe,
    Reuse,
}

pub(crate) struct Plan {
    store: File,
    workspace: [u8; 32],
    previous: BTreeMap<String, String>,
    next: BTreeMap<String, String>,
    context: String,
    miss: &'static str,
    pub functions: BodyCache,
    // Scratch for one traversal at a time. Only verified function IDs index seen.
    stack: Vec<FuncId>,
    seen: Vec<bool>,
    spare: Vec<FuncId>,
}

pub(crate) struct Decision {
    id: String,
    key: Option<String>,
    pub reason: &'static str,
    pub dependencies: Vec<FuncId>,
    pub blocker: Option<&'static str>,
}

impl Decision {
    pub fn hit(&self) -> bool {
        self.reason == "unchanged_pass"
    }
}

const LIMIT: u64 = 8 * 1024 * 1024;
// Fixed slots cap the local store without a global index or lock. A collision
// evicts a project only after its writer exits. Bind even failure markers to
// the full path digest so another project always gets a cold miss.
const SLOTS: u8 = 64;

static BUILD: std::sync::OnceLock<blake3::Hash> = std::sync::OnceLock::new();

#[cfg(any(unix, windows))]
mod image;

fn hash_executable() -> io::Result<blake3::Hash> {
    let mut file = File::open(std::env::current_exe()?)?;
    #[cfg(any(unix, windows))]
    {
        let size = file.metadata()?.len();
        if size >= 16 * 1024 * 1024 && std::thread::available_parallelism().is_ok_and(|n| n.get() >= 4) {
            if let Ok(digest) = image::parallel_prefix(&file, size) {
                if file.metadata()?.len() == size {
                    return Ok(digest);
                }
            }
            // Retry the whole file on a worker failure or a concurrent
            // resize. Windows positioned reads can change the cursor.
            file.rewind()?;
        }
    }
    Ok(blake3::Hasher::new().update_reader(file)?.finalize())
}

fn compiler_digest() -> io::Result<blake3::Hash> {
    if let Some(build) = BUILD.get() {
        return Ok(*build);
    }
    let digest = hash_executable()?;
    Ok(*BUILD.get_or_init(|| digest))
}

/// Hash the complete executable while compiling the test program. Keep
/// the verdict lock and invalidation after successful compilation. On a
/// spawn or I/O failure the normal synchronous open retries the digest.
pub(crate) fn prepare<T>(enabled: bool, compile: impl FnOnce() -> T) -> T {
    if !enabled || BUILD.get().is_some() {
        return compile();
    }
    std::thread::scope(|scope| {
        let _worker = std::thread::Builder::new().spawn_scoped(scope, compiler_digest);
        compile()
    })
}

impl Plan {
    pub fn open(path: &str, seed: u64, cases: usize) -> io::Result<Self> {
        Self::open_for_backend(path, seed, cases, "vm-v2")
    }

    pub fn open_for_backend(
        path: &str,
        seed: u64,
        cases: usize,
        backend_tag: &str,
    ) -> io::Result<Self> {
        let store_dir = match backend_tag {
            "vm-v2" => "tests-v2",
            "jit-v2" => "tests-jit-v2",
            "jit-verify-v2" => "tests-jit-verify-v2",
            other => {
                return Err(io::Error::other(format!(
                    "unsupported test verdict backend tag `{other}`"
                )))
            }
        };
        let root = std::env::var_os("SLIME_CACHE_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/slime")))
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("slime/cache")))
            .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".cache/slime")))
            .ok_or_else(|| io::Error::other("no cache directory"))?
            .join(store_dir);
        fs::create_dir_all(&root)?;
        let identity = fs::canonicalize(path)?;
        let digest = blake3::hash(identity.as_os_str().as_encoded_bytes());
        let bucket = root.join(format!("{:02x}", digest.as_bytes()[0] % SLOTS));
        if let Ok(meta) = bucket.symlink_metadata() {
            if !meta.is_file() {
                return Err(io::Error::other("test verdict slot is not a regular file"));
            }
        }
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
        }
        let mut store = options.open(bucket)?;
        store.lock()?;
        let mut data = Vec::new();
        Read::by_ref(&mut store)
            .take(LIMIT + 1)
            .read_to_end(&mut data)?;
        // Truncate before executing so a killed runner leaves an empty slot and
        // cannot resurrect an older pass. This is a disposable local cache:
        // process crashes observe the truncation in the page cache, and torn
        // writes fail the BLAKE3 checksum on read and fall back to cold runs.
        store.set_len(0)?;
        store.rewind()?;
        let build = compiler_digest()?;
        let settings = blake3::hash(format!("{seed} {cases}").as_bytes());
        let context = format!("{backend_tag} {digest} {build} {settings}");
        let (previous, miss) = match decode(&data, &context) {
            Ok(prior) => (prior, "no_record"),
            Err(reason) => (BTreeMap::new(), reason),
        };
        Ok(Self {
            store,
            workspace: *digest.as_bytes(),
            previous,
            next: BTreeMap::new(),
            context,
            miss,
            functions: BodyCache::default(),
            stack: Vec::new(),
            seen: Vec::new(),
            spare: Vec::new(),
        })
    }

    pub fn decide(&mut self, module: &Module, fid: FuncId, name: &str, max_steps: u64) -> Decision {
        let id = blake3::keyed_hash(&self.workspace, name.as_bytes()).to_string();
        let mut dependencies = std::mem::take(&mut self.spare);
        let result = self.fingerprint(module, fid, name, max_steps, &mut dependencies);
        // Blocked tests can leave a partially traversed graph. Restore the
        // marks here, even if the decision is never recorded.
        for dependency in &dependencies {
            self.seen[dependency.index()] = false;
        }
        let blocker = result.as_ref().err().copied();
        let key = result.ok();
        let reason = match (&key, self.previous.get(&id)) {
            (None, _) => "unclassified",
            (_, None) => self.miss,
            (_, Some(old)) if old == "failed" => "previous_failure",
            (Some(key), Some(old)) if old == key => "unchanged_pass",
            _ => "behavior_changed",
        };
        Decision {
            id,
            key,
            reason,
            dependencies,
            blocker,
        }
    }

    pub fn record(&mut self, decision: Decision, passed: bool) {
        self.spare = decision.dependencies;
        self.spare.clear();
        if let Some(key) = decision.key {
            self.next
                .insert(decision.id, if passed { key } else { "failed".into() });
        }
    }

    pub fn finish(mut self) -> io::Result<()> {
        let mut data = format!("{}\n", self.context);
        for (id, key) in self.next {
            data.push_str(&id);
            data.push(' ');
            data.push_str(&key);
            data.push('\n');
            if data.len() as u64 + 32 > LIMIT {
                return Err(io::Error::other("verdict limit exceeded"));
            }
        }
        self.store
            .write_all(blake3::hash(data.as_bytes()).as_bytes())?;
        self.store.write_all(data.as_bytes())?;
        Ok(())
    }
}

fn decode(data: &[u8], context: &str) -> Result<BTreeMap<String, String>, &'static str> {
    if data.is_empty() {
        return Err("cache_empty");
    }
    if data.len() as u64 > LIMIT {
        return Err("cache_oversize");
    }
    let (sum, payload) = data.split_at_checked(32).ok_or("cache_corrupt")?;
    if sum != blake3::hash(payload).as_bytes() {
        return Err("cache_corrupt");
    }
    let mut lines = std::str::from_utf8(payload)
        .map_err(|_| "cache_corrupt")?
        .lines();
    let header = lines.next().ok_or("cache_version_changed")?;
    if header != context {
        let mut actual = header.split(' ');
        for (field, reason) in context.split(' ').zip([
            "cache_version_changed",
            "cache_slot_replaced",
            "compiler_changed",
            "settings_changed",
        ]) {
            if actual.next() != Some(field) {
                return Err(reason);
            }
        }
        return Err("cache_corrupt");
    }
    let mut records = BTreeMap::new();
    let digest = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    for line in lines {
        let (id, key) = line.split_once(' ').ok_or("cache_corrupt")?;
        if !digest(id)
            || !(digest(key) || key == "failed")
            || records.insert(id.to_owned(), key.to_owned()).is_some()
        {
            return Err("cache_corrupt");
        }
    }
    Ok(records)
}

#[test]
fn reject_mismatched_verdict_headers() {
    let current = "vm-v2 workspace compiler settings";
    let make = |text: &str| {
        [
            blake3::hash(text.as_bytes()).as_bytes().as_slice(),
            text.as_bytes(),
        ]
        .concat()
    };
    for (header, reason) in [
        ("vm-v1 workspace compiler settings", "cache_version_changed"),
        ("vm-v2 other compiler settings", "cache_slot_replaced"),
        ("vm-v2 workspace older settings", "compiler_changed"),
        ("vm-v2 workspace compiler other", "settings_changed"),
        ("vm-v2 workspace compiler settings extra", "cache_corrupt"),
        (
            "vm-v2 workspace compiler settings\n123 bad",
            "cache_corrupt",
        ),
    ] {
        assert_eq!(decode(&make(header), current), Err(reason));
    }
    assert_eq!(decode(&make(current), current), Ok(BTreeMap::new()));
}

#[test]
fn rejects_provider_tests_and_tracks_target_and_assertion_messages() {
    let src = r#"
test "msg" {
    assert 1 == 1, "first message"
}
"#;
    let mut base = slime_lower::compile_to_mir("tp_b02", src).expect("compile");
    slime_lower::verify_mir(&mut base).expect("verify");
    let (fid, name) = base
        .functions
        .iter()
        .find(|f| f.name.starts_with("__test_"))
        .map(|f| (f.id, f.name.clone()))
        .expect("test fn");
    let dir = std::env::temp_dir().join(format!("slime_tp_b02_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file_path = dir.join("case.slime");
    fs::write(&file_path, src).expect("write");
    let mut plan = Plan::open(file_path.to_str().expect("utf8"), 1, 1).expect("open plan");
    let fp_base = plan
        .decide(&base, fid, &name, 1000)
        .key
        .expect("baseline fingerprint");

    // 1. Passing control: comment/span shift (including carried_transfer spans) leaves fingerprint identical.
    let src_shifted = format!("// comment shifts spans\n{src}");
    let mut shifted = slime_lower::compile_to_mir("tp_b02", &src_shifted).expect("compile shifted");
    slime_lower::verify_mir(&mut shifted).expect("verify shifted");
    plan.functions.invalidate(fid);
    let fp_shifted = plan
        .decide(&shifted, fid, &name, 1000)
        .key
        .expect("shifted fingerprint");
    assert_eq!(fp_base, fp_shifted, "comment shift must keep fingerprint stable");

    let mut with_transfer_a = base.clone();
    with_transfer_a.functions[fid.index()].carried_transfer.push(
        slime_mir::semantics::Fact::proven(
            slime_mir::semantics::TransferObligation {
                subject: "param:x".into(),
                requirement: slime_mir::semantics::TransferRequirement::Send,
                status: slime_mir::semantics::TransferStatus::Satisfied,
                detail: "Foo".into(),
            },
            slime_mir::Span::new(0, 1, 2),
            slime_mir::semantics::FactOrigin::Declared,
        ),
    );
    let mut with_transfer_b = with_transfer_a.clone();
    with_transfer_b.functions[fid.index()].carried_transfer[0].span =
        slime_mir::Span::new(0, 40, 41);
    plan.functions.invalidate(fid);
    let fp_ta = plan
        .decide(&with_transfer_a, fid, &name, 1000)
        .key
        .expect("transfer a");
    plan.functions.invalidate(fid);
    let fp_tb = plan
        .decide(&with_transfer_b, fid, &name, 1000)
        .key
        .expect("transfer b");
    assert_eq!(fp_ta, fp_tb, "carried_transfer span shift must keep fingerprint stable");

    // 2. Provider fixture must be rejected (unclassified).
    let mut with_provider = base.clone();
    with_provider
        .provider_tests
        .insert(name.clone(), "fixture".into());
    assert!(
        plan.decide(&with_provider, fid, &name, 1000).key.is_none(),
        "provider_tests fixture must force verification"
    );

    // 3. Target switch must change the fingerprint.
    let mut other_target = base.clone();
    other_target.target = Some("web".to_owned());
    let fp_target = plan
        .decide(&other_target, fid, &name, 1000)
        .key
        .expect("target fingerprint");
    assert_ne!(fp_base, fp_target, "target switch must change test fingerprint");

    // 4. Assertion message text change must change the fingerprint.
    let src_msg = src.replace("first message", "second message");
    let mut msg_mod = slime_lower::compile_to_mir("tp_b02", &src_msg).expect("compile msg");
    slime_lower::verify_mir(&mut msg_mod).expect("verify msg");
    plan.functions.invalidate(fid);
    let fp_msg = plan
        .decide(&msg_mod, fid, &name, 1000)
        .key
        .expect("msg fingerprint");
    assert_ne!(
        fp_base, fp_msg,
        "changing assertion message must change test fingerprint"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn trap_terminator_message_change_invalidates_fingerprint() {
    let span = slime_mir::Span::new(0, 10, 20);
    let mut base = slime_mir::Module::new("tp_b04_trap");
    let mut f = slime_mir::Function::new("__test_0_trap_msg", Type::Unit, span);
    let b0 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Trap {
        code: slime_mir::TrapCode::Panic,
        span,
    });
    let fid = base.add_function(f);
    base.assertion_messages.insert(span, "first trap message".into());
    slime_lower::verify_mir(&mut base).expect("verify base");

    let mut changed = base.clone();
    changed
        .assertion_messages
        .insert(span, "second trap message".into());
    slime_lower::verify_mir(&mut changed).expect("verify changed");

    let dir = std::env::temp_dir().join(format!("slime_tp_b04_trap_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file_path = dir.join("case.slime");
    fs::write(&file_path, "test \"t\" {}\n").expect("write");
    let mut plan = Plan::open(file_path.to_str().expect("utf8"), 1, 1).expect("open plan");

    let fp_a = plan
        .decide(&base, fid, "__test_0_trap_msg", 1000)
        .key
        .expect("base fingerprint");
    plan.functions.invalidate(fid);
    let fp_b = plan
        .decide(&changed, fid, "__test_0_trap_msg", 1000)
        .key
        .expect("changed fingerprint");
    let _ = fs::remove_dir_all(&dir);
    assert_ne!(
        fp_a, fp_b,
        "changing Terminator::Trap message must change test fingerprint"
    );
}

#[test]
fn ten_thousand_edits_skip_vs_full_zero_missed_failures() {
    use slime_mir::{BinOp, ConstValue, Function, GlobalDef, GlobalId, Operand, Place, Rvalue, Span, Statement, Terminator};
    use slime_vm::{NullCapabilities, VmConfig, VmImage};

    let build_module = |helper_vals: [i32; 4], global_init: i32, trap_msg: &str, comment_shift: u32| {
        let mut m = Module::new("b04_10k_skip");
        let g = m.add_global(GlobalDef {
            id: GlobalId(0),
            name: "base_offset".into(),
            ty: Type::I32,
            init: ConstValue::I32(global_init),
            is_param: false,
            is_mut: true,
            span: Span::new(0, 1 + comment_shift, 2 + comment_shift),
        });
        let g_unused = m.add_global(GlobalDef {
            id: GlobalId(1),
            name: "unrelated".into(),
            ty: Type::I32,
            init: ConstValue::I32(helper_vals[3]),
            is_param: false,
            is_mut: false,
            span: Span::new(0, 3 + comment_shift, 4 + comment_shift),
        });
        let _ = g_unused;
        // 3 private helpers (index 0..=2)
        let mut helpers = Vec::new();
        for (idx, &val) in helper_vals[..3].iter().enumerate() {
            let sp = Span::new(0, 10 + (idx as u32) * 10 + comment_shift, 15 + (idx as u32) * 10 + comment_shift);
            let mut h = Function::new(format!("helper_{idx}"), Type::I32, sp);
            let b0 = h.add_block();
            h.block_mut(b0).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::I32(val)),
                span: sp,
            });
            helpers.push(m.add_function(h));
        }
        // Test 0 checks helper_0 == 0
        // Test 1 checks helper_1 == 0
        // Test 2 checks helper_2 == 0 and reads/writes global 0 (expects global_init == 0)
        // Test 3 traps deterministically (verifies trap message invalidation)
        for (idx, &helper_id) in helpers.iter().enumerate().take(3) {
            let sp = Span::new(0, 100 + (idx as u32) * 20 + comment_shift, 110 + (idx as u32) * 20 + comment_shift);
            let mut t = Function::new(format!("__test_{idx}_case"), Type::Unit, sp);
            let v = t.add_local("v", Type::I32, true, sp);
            let ok = t.add_local("ok", Type::Bool, false, sp);
            let b0 = t.add_block();
            let b1 = t.add_block();
            t.block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(helper_id),
                args: vec![],
                dst: Some(Place::local(v)),
                next: b1,
                span: sp,
            });
            if idx == 2 {
                let gv = t.add_local("gv", Type::I32, false, sp);
                let sum = t.add_local("sum", Type::I32, false, sp);
                t.block_mut(b1).push(Statement::Assign {
                    place: Place::local(gv),
                    rvalue: Rvalue::ReadGlobal(g),
                    span: sp,
                });
                t.block_mut(b1).push(Statement::Assign {
                    place: Place::local(sum),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: Operand::copy_local(v),
                        rhs: Operand::copy_local(gv),
                    },
                    span: sp,
                });
                t.block_mut(b1).push(Statement::WriteGlobal {
                    global: g,
                    value: Operand::Const(ConstValue::I32(99)),
                    span: sp,
                });
                t.block_mut(b1).push(Statement::Assign {
                    place: Place::local(ok),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::copy_local(sum),
                        rhs: Operand::Const(ConstValue::I32(0)),
                    },
                    span: sp,
                });
            } else {
                t.block_mut(b1).push(Statement::Assign {
                    place: Place::local(ok),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::copy_local(v),
                        rhs: Operand::Const(ConstValue::I32(0)),
                    },
                    span: sp,
                });
            }
            t.block_mut(b1).push(Statement::Assert {
                cond: Operand::copy_local(ok),
                code: slime_mir::TrapCode::AssertFailed,
                span: sp,
            });
            t.block_mut(b1).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::Unit),
                span: sp,
            });
            m.add_function(t);
        }
        let sp_trap = Span::new(0, 200 + comment_shift, 205 + comment_shift);
        let mut tt = Function::new("__test_3_trap", Type::Unit, sp_trap);
        let b0 = tt.add_block();
        tt.block_mut(b0).set_term(Terminator::Trap {
            code: slime_mir::TrapCode::Panic,
            span: sp_trap,
        });
        m.add_function(tt);
        m.assertion_messages.insert(sp_trap, trap_msg.to_owned());
        m
    };

    let mut state = 0x51e0_b04d_1234_5678u64;
    let mut next_rand = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };

    let dir = std::env::temp_dir().join(format!("slime_tp_10k_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file_path = dir.join("case.slime");
    fs::write(&file_path, "test \"a\" {}\n").expect("write");

    let mut vals = [0i32; 4];
    let mut global_init = 0i32;
    let mut msg = "m0";
    let mut shift = 0u32;
    let mut cached_verdicts: BTreeMap<String, (String, bool)> = BTreeMap::new();
    let mut body_cache = BodyCache::default();
    let mut skipped_total = 0u64;
    let mut executed_total = 0u64;
    let mut failed_total = 0u64;

    for edit in 0..10_000usize {
        let pick = next_rand() % 7;
        match pick {
            0..=3 => {
                let idx = pick as usize;
                vals[idx] = if next_rand() % 5 == 0 { 1 } else { 0 };
            }
            4 => global_init = if next_rand() % 5 == 0 { 1 } else { 0 },
            5 => msg = if next_rand() % 2 == 0 { "m0" } else { "m1" },
            _ => shift = (shift + 3) % 50,
        }
        let m = build_module(vals, global_init, msg, shift);
        let image = VmImage::new(&m);
        // Simulate invalidating bodies on every edit except pure comment shifts.
        if pick != 6 {
            body_cache = BodyCache::default();
        }
        let mut plan = Plan {
            store: File::create(dir.join("slot")).expect("slot"),
            workspace: [0u8; 32],
            previous: cached_verdicts
                .iter()
                .map(|(k, (fp, ok))| (k.clone(), if *ok { fp.clone() } else { "failed".into() }))
                .collect(),
            next: BTreeMap::new(),
            context: "vm-v2 ws build cfg".into(),
            miss: "no_record",
            functions: std::mem::take(&mut body_cache),
            stack: Vec::new(),
            seen: Vec::new(),
            spare: Vec::new(),
        };
        for f in m.functions.iter().filter(|f| f.name.starts_with("__test_")) {
            let decision = plan.decide(&m, f.id, &f.name, 10_000);
            let mut vm = image.instantiate();
            vm.config = VmConfig {
                max_steps: 10_000,
                ..VmConfig::default()
            };
            let mut caps = NullCapabilities;
            let full_ok = vm.call(f.id, Vec::new(), &mut caps, None).is_ok();
            if decision.hit() {
                skipped_total += 1;
                assert!(
                    full_ok,
                    "MISSED FAILURE at edit {edit} test {} (vals={vals:?} global_init={global_init} msg={msg} shift={shift})",
                    f.name
                );
            } else {
                executed_total += 1;
            }
            if !full_ok {
                failed_total += 1;
            }
            if let Some(ref key) = decision.key {
                cached_verdicts.insert(decision.id.clone(), (key.clone(), full_ok));
            }
            plan.record(decision, full_ok);
        }
        body_cache = std::mem::take(&mut plan.functions);
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(skipped_total > 10_000, "expected substantial reuse: {skipped_total}");
    assert!(executed_total > 5_000, "expected real invalidations: {executed_total}");
    assert!(failed_total > 10_000, "expected real failures exercised: {failed_total}");
}

fn scalar(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Unit | Type::Bool | Type::I32 | Type::I64 | Type::U32 | Type::U64
    )
}

// A plan is scoped to one immutable, verified module and one invocation.
// Hash each body only once even if thousands of tests call the same helper.
#[derive(Default)]
pub(crate) struct BodyCache(BTreeMap<FuncId, Result<Body, &'static str>>);

impl BodyCache {
    pub fn invalidate(&mut self, id: FuncId) {
        self.0.remove(&id);
    }
}

struct Body {
    digest: blake3::Hash,
    calls: Vec<FuncId>,
    globals: Vec<GlobalId>,
}

impl Plan {
    fn fingerprint(
        &mut self,
        m: &Module,
        fid: FuncId,
        name: &str,
        max_steps: u64,
        deps: &mut Vec<FuncId>,
    ) -> Result<String, &'static str> {
        if m.contains_secrets {
            return Err("secret_module");
        }
        if m.forall_tests.contains_key(name) {
            return Err("property_test");
        }
        if m.provider_tests.contains_key(name) {
            return Err("provider_test");
        }
        if !m.extern_fns.is_empty() {
            return Err("foreign_module");
        }
        let mut h = blake3::Hasher::new();
        h.update(self.context.as_bytes());
        h.update(&max_steps.to_le_bytes());
        let mut module_inputs = Encoding::default();
        (
            &m.target,
            &m.adapted_slice_elements,
            m.carried_type_transfer.len(),
        )
            .hash(&mut module_inputs);
        for fact in &m.carried_type_transfer {
            (&fact.value, fact.certainty, fact.origin).hash(&mut module_inputs);
        }
        h.update(blake3::hash(&module_inputs.0).as_bytes());
        // Release expectations live outside the MIR body. Changing only the
        // fixture must invalidate this test even when every callee is reused.
        if let Some(expected) = m.release_tests.get(name) {
            h.update(b"releases\0");
            h.update(blake3::hash(expected.as_bytes()).as_bytes());
        }
        let mut referenced_globals = BTreeSet::new();
        self.seen.resize(m.functions.len(), false);
        self.stack.clear();
        self.stack.push(fid);
        while let Some(id) = self.stack.pop() {
            let visited = self.seen.get_mut(id.index()).ok_or("missing_body")?;
            if *visited {
                continue;
            }
            *visited = true;
            deps.push(id);
            let f = &m.functions[id.index()];
            let body = self
                .functions
                .0
                .entry(id)
                .or_insert_with(|| classify(f, Some(m)))
                .as_ref()
                .map_err(|reason| *reason)?;
            self.stack.extend_from_slice(&body.calls);
            referenced_globals.extend(body.globals.iter().copied());
            h.update(body.digest.as_bytes());
        }
        // Each test starts on an isolated image with globals reset to `init`.
        // Hashing every transitively read/written global definition ensures
        // edits to those globals invalidate the test while unrelated globals do not.
        for gid in referenced_globals {
            let def = m.globals.get(gid.index()).ok_or("missing_global")?;
            let mut global_enc = Encoding::default();
            (def.id, &def.name, &def.ty, &def.init, def.is_param, def.is_mut)
                .hash(&mut global_enc);
            h.update(b"global\0");
            h.update(blake3::hash(&global_enc.0).as_bytes());
        }
        Ok(h.finalize().to_string())
    }
}

// Rust Hash encodings are local to the exact compiler binary in the key.
// Buffer the small field writes and retain the full 256-bit digest.
#[derive(Default)]
struct Encoding(Vec<u8>);

impl Hasher for Encoding {
    fn write(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }
    fn finish(&self) -> u64 {
        let mut prefix = [0; 8];
        prefix.copy_from_slice(&blake3::hash(&self.0).as_bytes()[..8]);
        u64::from_le_bytes(prefix)
    }
}

fn classify(f: &slime_mir::Function, module: Option<&Module>) -> Result<Body, &'static str> {
    if !f.needs.is_empty() {
        return Err("capability");
    }
    if f.intrinsic.is_some() {
        return Err("intrinsic");
    }
    if f.extern_c.is_some() {
        return Err("foreign_function");
    }
    let mut encoded = Encoding::default();
    // Traverse the complete layout graph, including nested enum payloads.
    // Mutable loans can only point into this test's local storage: every
    // callee is checked and globals, foreign calls and providers
    // remain ineligible. Keep the isolated leaf compiler scalar-only.
    let mut pending = f.locals.iter().map(|l| &l.ty).collect::<Vec<_>>();
    pending.push(&f.ret_ty);
    let mut records = BTreeSet::new();
    let mut enums = BTreeSet::new();
    let mut tables = BTreeSet::new();
    // A constructor identifies a table instance, whereas a local's type
    // identifies its row layout. Hash the mapping as well as both endpoints.
    let mut constructed = Vec::new();
    for stmt in f.blocks.iter().flat_map(|block| &block.stmts) {
        if let Statement::Assign {
            rvalue: Rvalue::TableNew { table_id, .. },
            ..
        } = stmt
        {
            let def = module
                .and_then(|m| m.tables.get(table_id.index()))
                .ok_or("missing_table")?;
            (table_id, &def.name, def.elem_type).hash(&mut encoded);
            constructed.push(Type::Table(def.elem_type));
        }
    }
    pending.extend(&constructed);
    while let Some(ty) = pending.pop() {
        if scalar(ty) {
            continue;
        }
        let m = module.ok_or("non_scalar")?;
        match ty {
            Type::Ref { inner, .. } | Type::Array(inner, _) => pending.push(inner),
            Type::Slice { elem, .. } if scalar(elem) => (),
            Type::Tuple(types) => pending.extend(types),
            Type::Enum(id) => {
                if !enums.insert(*id) {
                    continue;
                }
                if m.linear_enums.contains(id) {
                    return Err("linear_enum");
                }
                let e = m.enums.get(id.index()).ok_or("missing_layout")?;
                (ty, &e.name, e.is_copy, e.variants.len()).hash(&mut encoded);
                for variant in &e.variants {
                    (&variant.name, &variant.payload).hash(&mut encoded);
                    pending.extend(&variant.payload);
                }
            }
            Type::Struct(id) => {
                if !records.insert(*id) {
                    continue;
                }
                let record = m.structs.get(id.index()).ok_or("missing_layout")?;
                if record.is_world
                    || m.shared_structs.contains_key(id)
                    || m.linear_structs.contains(id)
                    || m.owned_structs.contains(id)
                    || m.view_structs.contains(id)
                    || m.fat_ptr_structs.contains_key(id)
                {
                    return Err("resource_record");
                }
                (ty, &record.name, record.is_copy, record.fields.len()).hash(&mut encoded);
                for (i, field) in record.fields.iter().enumerate() {
                    (
                        &field.name,
                        &field.ty,
                        &field.default_value,
                        m.narrow_fields.get(&(*id, i)),
                        m.narrow_field_shapes.get(&(*id, i)),
                    )
                        .hash(&mut encoded);
                    pending.push(&field.ty);
                }
            }
            Type::Table(id) => {
                if !tables.insert(*id) {
                    continue;
                }
                let rows = m.table_types.get(id.index()).ok_or("missing_layout")?;
                (
                    ty,
                    &rows.name,
                    &rows.elem_ty,
                    rows.buffer.as_ref().map(|b| b.narrow_bits),
                    m.narrow_buffer_shapes.get(id),
                )
                    .hash(&mut encoded);
                pending.push(&rows.elem_ty);
            }
            // Handles are inert values. Reads and writes require the local
            // table, whose constructor and full element layout are tracked.
            Type::Handle(_) => (),
            Type::Columns(_) | Type::ColumnsView { .. } => return Err("collection_storage"),
            _ => return Err("unclassified_type"),
        }
    }
    let mut calls = Vec::new();
    let mut globals = Vec::new();
    let mut body = f.clone();
    // Hash decoded assertion and trap message strings before erasing spans so
    // message edits invalidate while comments/line shifts stay cache-stable.
    if let Some(m) = module {
        for block in &body.blocks {
            for stmt in &block.stmts {
                if let Statement::Assert { span, .. } = stmt {
                    m.assertion_messages.get(span).hash(&mut encoded);
                }
            }
            if let Terminator::Trap { span, .. } = &block.terminator {
                m.assertion_messages.get(span).hash(&mut encoded);
            }
        }
    }
    body.erase_source_locations();
    for block in &body.blocks {
        for stmt in &block.stmts {
            match stmt {
                Statement::Assign {
                    rvalue: Rvalue::Use(_) | Rvalue::BinaryOp { .. } | Rvalue::UnaryOp { .. },
                    ..
                }
                | Statement::Assert { .. }
                | Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. } => (),
                Statement::Assign {
                    rvalue: Rvalue::ReadGlobal(gid),
                    ..
                }
                | Statement::WriteGlobal { global: gid, .. }
                    if module.is_some() =>
                {
                    globals.push(*gid);
                }
                Statement::Assign {
                    rvalue:
                        Rvalue::TableNew { .. }
                        | Rvalue::TableLen { .. }
                        | Rvalue::BufferCapacity { .. }
                        | Rvalue::TableMetric { .. }
                        | Rvalue::TableContains { .. }
                        | Rvalue::TableInsert { .. }
                        | Rvalue::TableTryInsert { .. }
                        | Rvalue::TableGet { .. }
                        | Rvalue::TableGetMut { .. }
                        | Rvalue::TableGetAt { .. }
                        | Rvalue::TableHandleAt { .. }
                        | Rvalue::StaticBytes(_)
                        | Rvalue::Borrow { .. }
                        | Rvalue::EnumTag(_)
                        | Rvalue::HandleParts(_)
                        | Rvalue::Subslice { .. }
                        | Rvalue::SliceOffset { .. }
                        | Rvalue::Len(_)
                        | Rvalue::Cast { .. }
                        | Rvalue::Aggregate {
                            kind:
                                slime_mir::AggregateKind::Struct(_)
                                | slime_mir::AggregateKind::Enum { .. }
                                | slime_mir::AggregateKind::Tuple
                                | slime_mir::AggregateKind::Array(_),
                            ..
                        },
                    ..
                }
                | Statement::TableReserve { .. }
                | Statement::TableSet { .. }
                | Statement::TableSetAt { .. }
                | Statement::TableRemove { .. }
                | Statement::TableSwapRemove { .. }
                | Statement::TableTake { .. }
                | Statement::Drop { .. }
                    if module.is_some() => {}
                Statement::TableRetainMut { callback, .. }
                | Statement::TablePairMut { callback, .. }
                | Statement::TableForEachPairMut { callback, .. }
                    if module.is_some() =>
                {
                    calls.push(*callback)
                }
                _ => return Err("unclassified_statement"),
            }
        }
        match &block.terminator {
            Terminator::Call {
                callee: Operand::FuncRef(target),
                ..
            } => calls.push(*target),
            Terminator::Call { .. } => return Err("indirect_call"),
            Terminator::Goto(_)
            | Terminator::Branch { .. }
            | Terminator::SwitchInt { .. }
            | Terminator::Return { .. }
            | Terminator::Trap { .. }
            | Terminator::Unreachable { .. } => (),
        }
    }
    body.hash(&mut encoded);
    Ok(Body {
        digest: blake3::hash(&encoded.0),
        calls,
        globals,
    })
}

pub(crate) fn closed_leaf(f: &slime_mir::Function) -> bool {
    classify(f, None).is_ok_and(|body| body.calls.is_empty())
}
