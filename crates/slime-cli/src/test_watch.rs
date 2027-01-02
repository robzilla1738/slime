//! Resident check and test runner. Reconcile the input digest before publishing results.
//! A revision with unrecognized changes goes through normal package compilation.
use crate::commands::{json_escape, TestProgram};
use crate::source_watch::{revision, Change, Inputs, Notifications, Refresh, Snapshot};
use slime_diagnostics::FileId;
use slime_mir::Span;
use slime_pkg::Manifest;
use slime_syntax::{lex_with_edition, token::TokenKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) enum PatchOutcome {
    Applied,
    /// `mir` is untouched and the single changed patchable file was empty or
    /// syntactically incomplete; carry that snapshot so retry can recover
    /// incrementally if the write completes during a failed cold compile.
    Transient(Snapshot),
    Failed,
}

pub(crate) trait Revision {
    fn inputs(&self) -> &Inputs;
    fn into_inputs(self) -> Inputs;
    fn patch(&mut self, files: Snapshot, watcher: Option<&mut Notifications>) -> PatchOutcome;
    fn publish(&mut self, _file: &str) {}
    fn rejection(&self, _json: bool) -> Option<String> {
        None
    }
}

impl Revision for TestProgram {
    fn publish(&mut self, file: &str) {
        if let Some((seed, cases)) = self.pending_empty.take() {
            if let Err(error) = crate::test_plan::Plan::open(file, seed, cases)
                .and_then(crate::test_plan::Plan::finish)
            {
                eprintln!("could not persist empty test suite: {error}");
            }
        }
    }
    fn into_inputs(self) -> Inputs {
        self.inputs
    }
    fn inputs(&self) -> &Inputs {
        &self.inputs
    }
    fn patch(&mut self, files: Snapshot, mut watcher: Option<&mut Notifications>) -> PatchOutcome {
        if self.gpu.is_some() || self.mir.contains_secrets {
            return PatchOutcome::Failed;
        }
        let Some(mut edit) = VerifiedEdit::read(&self.inputs, files, watcher.as_deref_mut()) else {
            return if watcher.is_some() && self.inputs.snapshot() == self.inputs.files {
                PatchOutcome::Applied
            } else {
                PatchOutcome::Failed
            };
        };
        let mut retried = false;
        let (id, path) = loop {
            match patch_revision(
                &mut self.inputs,
                &mut self.sources,
                &mut self.mir,
                edit,
                WatchMode::Test,
            ) {
                PatchResult::Applied(id, path) => break (id, path),
                PatchResult::Mutated => return PatchOutcome::Failed,
                PatchResult::Unmodified { files, transient } => {
                    let Some(w) = (!retried).then_some(watcher.as_deref_mut()).flatten() else {
                        return if transient {
                            PatchOutcome::Transient(files)
                        } else {
                            PatchOutcome::Failed
                        };
                    };
                    // If an empty or partial in-place save finished right after
                    // settle() returned, retry the newer snapshot once before
                    // falling back to package compilation.
                    let latest = self.inputs.snapshot();
                    if latest == self.inputs.files {
                        return PatchOutcome::Applied;
                    }
                    if latest == files {
                        return if transient {
                            PatchOutcome::Transient(files)
                        } else {
                            PatchOutcome::Failed
                        };
                    }
                    let Some(settled) = w.settle(&self.inputs, latest, false) else {
                        return if self.inputs.snapshot() == self.inputs.files {
                            PatchOutcome::Applied
                        } else {
                            PatchOutcome::Failed
                        };
                    };
                    let Some(next) = VerifiedEdit::read(&self.inputs, settled, None) else {
                        return PatchOutcome::Failed;
                    };
                    edit = next;
                    retried = true;
                }
            }
        };
        self.bodies.invalidate(id);
        debug_assert!({
            let f = &self.mir.functions[id.index()];
            !f.is_step
                && f.intrinsic.is_none()
                && !f.blocks.iter().flat_map(|b| &b.stmts).any(|s| {
                    matches!(s, slime_mir::Statement::Assign { rvalue: slime_mir::Rvalue::StaticBytes(_), .. })
                })
        });
        if let Some(lock) = self.lockfile.as_mut() {
            for p in &mut lock.packages {
                let Some(root) = self.inputs.roots.get(&p.name) else {
                    return PatchOutcome::Failed;
                };
                if path.starts_with(root) {
                    if p.trusted || p.git_rev.is_some() || p.ed25519_sig.is_some() {
                        return PatchOutcome::Failed;
                    }
                    let Some(sha256) = self.inputs.package_digest(root, &self.sources) else {
                        return PatchOutcome::Failed;
                    };
                    p.sha256 = sha256;
                }
            }
        }
        PatchOutcome::Applied
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Tests,
    Check,
    Stdin,
}

// The writer fences a batch by sending "check" only after closing its files.
// Bound the read even if a client forgets the delimiter. Leave subsequent
// commands in Stdin's shared buffer so a pipelined request is never lost.
fn requested() -> Result<bool, String> {
    use std::io::{BufRead, Read, Write};
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = Vec::new();
    std::io::stdin().lock().take(8).read_until(b'\n', &mut line)
        .map_err(|e| format!("reading check request: {e}"))?;
    match line.as_slice() {
        b"" => Ok(false),
        b"check\n" | b"check\r\n" => Ok(true),
        _ => Err("slime check --stdin: expected check followed by a newline".to_owned()),
    }
}

fn refresh_fields(refresh: &Refresh) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let mut fields = format!(r#""refresh_ms":{:.3}"#, ms(refresh.elapsed));
    if let Some(v) = &refresh.vnodes {
        fields.push_str(&format!(
            r#","vnode_refresh":{{"changed":{},"adopted":{},"identity_ms":{:.6},"acquire_ms":{:.6},"register_ms":{:.6}}}"#,
            v.changed, v.adopted, ms(v.identity), ms(v.acquire), ms(v.register)
        ));
    }
    fields
}

impl Mode {
    fn wait(self, notifications: &mut Option<Notifications>, inputs: &Inputs) -> Result<Option<Change>, String> {
        if self != Self::Stdin {
            let watcher = notifications.as_mut().ok_or("watch initialization failed")?;
            return Ok(Some(watcher.wait(inputs, self == Self::Check)));
        }
        if !requested()? {
            return Ok(None);
        }
        let start = Instant::now();
        Ok(Some(Change {
            pending: None,
            files: inputs.snapshot(),
            wakeup: "stdin",
            refresh: Refresh::default(),
            settle_ms: start.elapsed().as_secs_f64() * 1000.0,
        }))
    }
}

pub(crate) fn run<P: Revision>(
    file: &str,
    json: bool,
    mode: Mode,
    compile: impl Fn() -> Result<P, String>,
    execute: impl Fn(&mut P, Instant, &mut String) -> Result<i32, String>,
) -> Result<i32, String> {
    let event = if mode == Mode::Tests { "tests" } else { "check" };
    let mut resident: Option<P> = None;
    let mut fallback: Option<P> = None;
    let mut failed_files: Option<Snapshot> = None;
    let mut notifications: Option<Notifications> = None;
    let mut previous: Option<Inputs> = None;
    let mut error = None;
    let mut generation = 0u64;
    let mut retry = 100;
    // Each wake belongs to one attempt. A superseded build or error retry
    // must never report the previous edit's notification and patch costs.
    let mut pending = Some(("startup", 0.0, Refresh::default(), 0.0));
    loop {
        let (wakeup, mut settle_ms, refresh, mut patch_ms) =
            pending.take().unwrap_or(("retry", 0.0, Refresh::default(), 0.0));
        let start = Instant::now();
        if resident.is_none() {
            if let Some(mut old) = fallback.take() {
                let failed = failed_files.take();
                let latest = old.inputs().snapshot();
                if latest == old.inputs().files {
                    resident = Some(old);
                } else if failed.as_ref() != Some(&latest) {
                    let settle_start = Instant::now();
                    let settled = if let Some(w) = notifications.as_mut() {
                        w.settle(old.inputs(), latest, false)
                    } else {
                        Some(latest)
                    };
                    settle_ms += settle_start.elapsed().as_secs_f64() * 1000.0;
                    match settled {
                        None if old.inputs().snapshot() == old.inputs().files => {
                            resident = Some(old);
                        }
                        Some(files) => {
                            let patch_start = Instant::now();
                            let outcome = old.patch(files, notifications.as_mut());
                            patch_ms += patch_start.elapsed().as_secs_f64() * 1000.0;
                            match outcome {
                                PatchOutcome::Applied => resident = Some(old),
                                PatchOutcome::Transient(snapshot) => {
                                    failed_files = Some(snapshot);
                                    fallback = Some(old);
                                }
                                PatchOutcome::Failed => previous = Some(old.into_inputs()),
                            }
                        }
                        None => previous = Some(old.into_inputs()),
                    }
                } else {
                    failed_files = failed;
                    fallback = Some(old);
                }
            }
        }
        let incremental = resident.is_some();
        let before = if let Some(inputs) = previous.as_ref() {
            Some(revision(&inputs.snapshot()))
        } else {
            failed_files.as_ref().map(revision)
        };
        let mut program = match resident.take().map(Ok).unwrap_or_else(&compile) {
            Ok(program) => program,
            Err(message) => {
                // An invalid edit can introduce a new import or a missing asset.
                // Rediscover until the graph is valid, reporting each error once.
                // A repair may touch many packages during one compile. Never
                // report a diagnostic from a known mixed input snapshot.
                let current_inputs = previous
                    .as_ref()
                    .or_else(|| fallback.as_ref().map(Revision::inputs));
                if current_inputs.map(|i| revision(&i.snapshot())) != before {
                    retry = 100;
                    continue;
                }
                if let Some(old) = fallback.take() {
                    failed_files = None;
                    previous = Some(old.into_inputs());
                }
                if mode == Mode::Stdin || error.as_ref() != Some(&(before, message.clone())) {
                    generation += 1;
                    if json {
                        use slime_lsp::json::{parse_json, JsonValue};
                        let details = match parse_json(&message) {
                            Ok(JsonValue::Array(_)) => format!(r#""diagnostics":{message}"#),
                            _ => format!(r#""message":"{}""#, json_escape(&message)),
                        };
                        let observed =
                            before.map_or_else(|| "null".into(), |id| format!(r#""{id}""#));
                        println!(
                            r#"{{"event":"error","generation":{generation},"observed_revision":{observed},"file":"{}",{details}}}"#,
                            json_escape(file)
                        );
                    } else {
                        eprintln!("{message}");
                    }
                    error = Some((before, message));
                    retry = 100;
                }
                if mode == Mode::Stdin {
                    if !requested()? {
                        return Ok(0);
                    }
                    pending = Some(("stdin", 0.0, Refresh::default(), 0.0));
                    continue;
                }
                if let (Some(w), Some(inputs)) = (&mut notifications, &previous) {
                    w.receive(inputs, Duration::from_millis(retry));
                } else {
                    std::thread::sleep(Duration::from_millis(retry));
                }
                retry = (retry * 2).min(2000);
                continue;
            }
        };
        previous = None;
        fallback = None;
        failed_files = None;
        if !incremental {
            notifications = (mode != Mode::Stdin).then(|| Notifications::new(program.inputs()));
            #[cfg(target_os = "macos")]
            if mode == Mode::Check {
                if let Some(watcher) = &mut notifications {
                    watcher.enable_editor_channel();
                }
            }
            // Error recovery bypasses Notifications::wait because the graph
            // may have changed. Give newly discovered inputs the same settling
            // interval before accepting the repair, including an empty suite.
            if error.is_some() && mode != Mode::Stdin {
                let settle = Instant::now();
                std::thread::sleep(crate::source_watch::SETTLE_TIME);
                settle_ms += settle.elapsed().as_secs_f64() * 1000.0;
            }
            // Avoid executing a superseded suite and replacing saved verdicts.
            // Still reconcile after execution to catch edits during a test.
            if (event == "tests" || error.is_some())
                && program.inputs().snapshot() != program.inputs().files
            {
                previous = Some(program.into_inputs());
                continue;
            }
        }
        // Tests stream progress. Report checks only after verifying every input.
        let id = revision(&program.inputs().files);
        if let Some(message) = program.rejection(json) {
            // An invalid signature never becomes executable or reusable.
            // Reconcile every input, even when only one event woke us up.
            if program.inputs().snapshot() == program.inputs().files {
                generation += 1;
                if json {
                    let refresh = refresh_fields(&refresh);
                    println!(
                        r#"{{"event":"error","generation":{generation},"observed_revision":"{id}","file":"{}","incremental":true,"wakeup":"{wakeup}","settle_ms":{settle_ms:.3},{refresh},"patch_ms":{patch_ms:.3},"diagnostics":{message}}}"#,
                        json_escape(file)
                    );
                } else {
                    println!("revision {generation} ({id})");
                    eprintln!("{message}");
                }
            } else {
                previous = Some(program.into_inputs());
                continue;
            }
        } else {
            if !json && mode == Mode::Tests {
                println!("revision {} ({id})", generation + 1);
            }
            let mut summary = String::new();
            let execution = Instant::now();
            let _code = execute(&mut program, start, &mut summary)?;
            let execute_ms = execution.elapsed().as_secs_f64() * 1000.0;
            let verify = Instant::now();
            if program.inputs().snapshot() != program.inputs().files {
                previous = Some(program.into_inputs());
                continue;
            }
            program.publish(file);
            error = None;
            generation += 1;
            if json {
                let verify_ms = verify.elapsed().as_secs_f64() * 1000.0;
                let refresh = refresh_fields(&refresh);
                let body = summary.strip_prefix('{').ok_or("missing test summary")?;
                println!(
                    r#"{{"event":"{event}","generation":{generation},"revision":"{id}","incremental":{incremental},"wakeup":"{wakeup}","settle_ms":{settle_ms:.3},{refresh},"patch_ms":{patch_ms:.3},"execute_ms":{execute_ms:.3},"reconcile_ms":{verify_ms:.3},{body}"#
                );
            } else if mode != Mode::Tests {
                println!("revision {generation} ({id})");
                eprint!("{summary}");
                println!("ok: {file} (0 errors)");
            }
        }
        let Some(change) = mode.wait(&mut notifications, program.inputs())? else {
            return Ok(0);
        };
        let patch = Instant::now();
        let outcome = if change.files == program.inputs().files {
            PatchOutcome::Applied
        } else {
            program.patch(change.files, notifications.as_mut())
        };
        let patch_ms = patch.elapsed().as_secs_f64() * 1000.0;
        let mut settle_ms = change.settle_ms;
        let stable = if let Some(check) = change.pending {
            let start = Instant::now();
            let watcher = notifications.as_mut().ok_or("missing check watcher")?;
            let stable = check.confirm(watcher, program.inputs());
            // Attribute only the remaining wait to settling. The patch
            // already accounts for time spent inside the quiet interval.
            settle_ms += start.elapsed().as_secs_f64() * 1000.0;
            stable
        } else {
            true
        };
        match outcome {
            PatchOutcome::Applied if stable => {
                resident = Some(program);
                pending = Some((change.wakeup, settle_ms, change.refresh, patch_ms));
            }
            PatchOutcome::Transient(snapshot) if stable && mode == Mode::Tests => {
                failed_files = Some(snapshot);
                fallback = Some(program);
            }
            _ => {
                previous = Some(program.into_inputs());
                pending = Some((change.wakeup, settle_ms, change.refresh, patch_ms));
            }
        }
    }
}

// Move only complete source ranges outside the replacement. Any ambiguous
// location forces normal compilation. A failed patch discards the resident
// program before execution, including its partially shifted syntax and MIR.
fn relocate_suffix(
    mir: &mut slime_mir::Module,
    replaced: Span,
    new_end: u32,
    skip: Option<slime_mir::FuncId>,
) -> Option<()> {
    if replaced.end == new_end {
        return Some(());
    }
    let shift = |span: Span| -> Option<Span> {
        if span.file != replaced.file || span.end <= replaced.start {
            return Some(span);
        }
        let move_offset = |n: u32| n.checked_sub(replaced.end)?.checked_add(new_end);
        Some(Span::new(
            span.file,
            move_offset(span.start)?,
            move_offset(span.end)?,
        ))
    };
    for f in &mut mir.functions {
        if Some(f.id) == skip {
            continue;
        }
        let old = f.span;
        let next = shift(old)?;
        if (!old.is_synthetic() && !f.all_spans_within(old))
            || (old != next && !f.relocate_source_spans_in_place(old, next))
        {
            return None;
        }
    }
    for global in &mut mir.globals {
        global.span = shift(global.span)?;
    }
    // The VM looks up messages and embedded bytes by exact statement span.
    fn rekey<T>(
        map: &mut std::collections::BTreeMap<Span, T>,
        shift: impl Fn(Span) -> Option<Span>,
    ) -> Option<()> {
        for (span, value) in std::mem::take(map) {
            if map.insert(shift(span)?, value).is_some() {
                return None;
            }
        }
        Some(())
    }
    rekey(&mut mir.embedded_assets, shift)?;
    rekey(&mut mir.assertion_messages, shift)
}

fn lower_closed_leaf(
    module: &slime_syntax::ast::Module,
    item: &slime_syntax::ast::Item,
    func: &slime_mir::Function,
) -> Option<(
    slime_mir::Function,
    std::collections::BTreeMap<Span, String>,
)> {
    let ast = slime_syntax::ast::Module {
        edition: module.edition,
        inner_docs: Vec::new(),
        attrs: Vec::new(),
        items: vec![item.clone()],
        span: module.span,
    };
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &ast);
    if !hir.diagnostics.is_empty() || hir.fns.len() != 1 || hir.has_secrets {
        return None;
    }
    let check = slime_check::check_module_with_edition(&hir, module.edition);
    if !check.diagnostics.is_empty() {
        return None;
    }
    let mut mir = slime_lower::lower_to_mir_with_profile(
        "leaf",
        &hir,
        &check,
        slime_lower::BuildProfile::Dev,
    )
    .ok()?;
    slime_lower::verify_mir(&mut mir).ok()?;
    if mir.contains_secrets
        || mir.functions.len() != 1
        || !mir.globals.is_empty()
        || !mir.extern_fns.is_empty()
    {
        return None;
    }
    let mut f = mir.functions.pop()?;
    if !crate::test_plan::closed_leaf(&f) {
        return None;
    }
    f.name = func.name.clone();
    f.id = func.id;
    f.is_pub = func.is_pub;
    Some((f, mir.assertion_messages))
}

enum PatchError {
    Unmodified,
    Mutated,
}

enum PatchResult {
    Applied(slime_mir::FuncId, PathBuf),
    Unmodified { files: Snapshot, transient: bool },
    Mutated,
}

fn is_incomplete_source(id: FileId, edition: slime_pkg::Edition, text: &str) -> bool {
    text.is_empty()
        || lex_with_edition(id, text, edition).diagnostics.has_errors()
        || slime_syntax::parse_with_edition(id, text, edition)
            .diagnostics
            .has_errors()
}

fn patch_release(
    mir: &mut slime_mir::Module,
    fid: slime_mir::FuncId,
    edition: slime_pkg::Edition,
    old: &str,
    new: &str,
    first: usize,
    updated_end: u32,
) -> Result<(), PatchError> {
    let func = mir.functions.get_mut(fid.index()).ok_or(PatchError::Unmodified)?;
    let id = FileId(func.span.file);
    let start = func.span.start as usize;
    let end = func.span.end;
    // Parse in file context so a changed quote or delimiter cannot
    // silently absorb a neighbouring declaration. Only the release
    // expectation is stored outside the already-verified body.
    let parse_test = |source: &str, end: u32| {
        let parsed = slime_syntax::parse_with_edition(id, source, edition);
        if parsed.diagnostics.has_errors() {
            return None;
        }
        let item = parsed
            .module
            .items
            .into_iter()
            .find(|item| item.span.start as usize == start && item.span.end == end)?;
        let slime_syntax::ast::ItemKind::Test(test) = item.kind else {
            return None;
        };
        (item.attrs.is_empty() && test.params.is_empty()).then_some(test)
    };
    let before = parse_test(old, end).ok_or(PatchError::Unmodified)?;
    let after = parse_test(new, updated_end).ok_or(PatchError::Unmodified)?;
    let body = |span: slime_diagnostics::Span| Span::new(id.0, span.start, span.end);
    let left = body(before.body.span);
    let right = body(after.body.span);
    if first < before.name_span.end as usize
        || before.name_span != after.name_span
        || before.name != after.name
        || before.needs != after.needs
        || before.replay != after.replay
        || before.releases == after.releases
        || mir.release_tests.get(&func.name) != before.releases.as_ref()
        || old.get(left.start as usize..) != new.get(right.start as usize..)
        || old.get(left.start as usize..).is_none()
    {
        return Err(PatchError::Unmodified);
    }
    if !func.relocate_test_body(left, right) {
        return Err(PatchError::Mutated);
    }
    if let Some(expected) = after.releases {
        mir.release_tests.insert(func.name.clone(), expected);
    } else {
        mir.release_tests.remove(&func.name);
    }
    let header = Span::new(id.0, before.name_span.end, left.start);
    relocate_suffix(mir, header, right.start, Some(fid)).ok_or(PatchError::Mutated)
}

enum WatchMode {
    Check,
    Test,
}

// Bind the edited text to the snapshot that selected it. Both the fast
// check paths and leaf lowering consume this same verified buffer.
struct VerifiedEdit {
    files: Snapshot,
    path: PathBuf,
    id: FileId,
    edition: slime_pkg::Edition,
    hash: blake3::Hash,
    text: String,
}

impl VerifiedEdit {
    fn read(inputs: &Inputs, files: Snapshot, retry: Option<&mut Notifications>) -> Option<Self> {
        if inputs.locked || files.len() != inputs.files.len() {
            return None;
        }
        let mut changes = files
            .iter()
            .filter(|(p, v)| inputs.files.get(*p) != Some(*v));
        let (path, &Some(hash)) = changes.next()? else {
            return None;
        };
        if changes.next().is_some() {
            return None;
        }
        let &(id, edition) = inputs.patchable.get(path)?;
        let bytes = inputs.read(path)?;
        if blake3::hash(&bytes) != hash {
            // A test watcher may have settled a partial in-place write.
            // No program state has changed yet. Settle the entire graph once
            // more and require a single, digest-matched leaf on that snapshot.
            let files = retry?.settle(inputs, inputs.snapshot(), false)?;
            return Self::read(inputs, files, None);
        }
        let text = String::from_utf8(bytes).ok()?;
        Some(Self {
            path: path.clone(),
            files,
            id,
            edition,
            hash,
            text,
        })
    }
}

// A trivia-only save moves MIR locations immediately, but may never be
// followed by a code edit. Defer syntax relocation until the next leaf.
// Preserve just the first pre-edit text across a burst of comment changes.
pub(crate) struct LeafSyntax {
    module: slime_syntax::ast::Module,
    digest: blake3::Hash,
    before_comments: Option<String>,
}

impl LeafSyntax {
    fn defer_comment(&mut self, id: FileId, old: &str) {
        if self.module.span.file == id {
            self.before_comments.get_or_insert_with(|| old.to_owned());
        }
    }

    fn resume(
        mut self,
        id: FileId,
        edition: slime_pkg::Edition,
        current: &str,
    ) -> Option<slime_syntax::ast::Module> {
        if self.module.span.file != id || self.module.edition != edition {
            return None;
        }
        if blake3::hash(current.as_bytes()) == self.digest {
            return Some(self.module);
        }
        let previous = self.before_comments?;
        if blake3::hash(previous.as_bytes()) != self.digest
            || leading_line(&previous, current).is_none()
            || !slime_syntax::reparse_module(&mut self.module, &previous, current)
        {
            return None;
        }
        Some(self.module)
    }
}

struct FunctionPlan {
    fid: slime_mir::FuncId,
    replaced: Span,
    updated_end: u32,
    old_messages: std::collections::BTreeMap<Span, String>,
    replacement: slime_mir::Function,
    messages: std::collections::BTreeMap<Span, String>,
    module: slime_syntax::ast::Module,
}

enum LeafPlan {
    Release {
        fid: slime_mir::FuncId,
        first: usize,
        updated_end: u32,
    },
    Function(Box<FunctionPlan>),
}

fn patch_revision(
    inputs: &mut Inputs,
    sources: &mut slime_diagnostics::SourceMap,
    mir: &mut slime_mir::Module,
    edit: VerifiedEdit,
    mode: WatchMode,
) -> PatchResult {
    let VerifiedEdit {
        files,
        path,
        id,
        edition,
        text: new,
        hash,
    } = edit;
    let plan = (|| -> Option<LeafPlan> {
        if mir.contains_secrets {
            return None;
        }
        let old = sources.get(id)?.source();
        let first = old.bytes().zip(new.bytes()).position(|(a, b)| a != b)?;
        let suffix = old.as_bytes()[first..]
            .iter()
            .rev()
            .zip(new.as_bytes()[first..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let old_end = old.len() - suffix;
        let new_end = new.len() - suffix;
        let delta =
            i64::from(u32::try_from(new.len()).ok()?) - i64::from(u32::try_from(old.len()).ok()?);
        let func = mir.functions.iter().find(|f| {
            f.span.file == id.0 && f.span.start as usize <= first && f.span.end as usize >= old_end
        })?;
        let start = func.span.start as usize;
        let end = func.span.end;
        let updated_end = u32::try_from(i64::from(end) + delta).ok()?;
        if matches!(mode, WatchMode::Test) && func.name.starts_with("__test_") {
            return Some(LeafPlan::Release {
                fid: func.id,
                first,
                updated_end,
            });
        }
        // Compile both versions independently. The old isolated MIR must match
        // the linked body exactly after remapping its symbol and ID.
        let original = old.get(start..end as usize)?;
        let updated = new.get(start..updated_end as usize)?;
        let before = lex_with_edition(id, original, edition);
        let after = lex_with_edition(id, updated, edition);
        if before.tokens.len() != after.tokens.len()
            || before.diagnostics.has_errors()
            || after.diagnostics.has_errors()
        {
            return None;
        }
        let mut offsets = (0, 0);
        for (a, b) in before.tokens.iter().zip(&after.tokens) {
            // Preserve the existing trivia-only fast path when token positions
            // match. Otherwise require byte-identical gaps between the literals.
            if a.has_newline_before != b.has_newline_before
                || (a.span != b.span
                    && original.get(offsets.0..a.span.start as usize)?
                        != updated.get(offsets.1..b.span.start as usize)?)
            {
                return None;
            }
            offsets = (a.span.end as usize, b.span.end as usize);
            if a.kind != b.kind
                && !matches!((&a.kind, &b.kind),
                    (TokenKind::Int { base: x, suffix: u, .. }, TokenKind::Int { base: y, suffix: v, .. })
                        if x == y && u == v)
            {
                return None;
            }
        }
        let mut module = if let Some(cached) = inputs
            .syntax
            .take()
            .and_then(|cache| cache.resume(id, edition, old))
        {
            cached
        } else {
            let parsed = slime_syntax::parse_with_edition(id, old, edition);
            if parsed.diagnostics.has_errors() {
                return None;
            }
            parsed.module
        };
        let syntax = &mut module;
        let isolated = |module: &slime_syntax::ast::Module, item_end: u32, change_end: usize| {
            let item = module
                .items
                .iter()
                .find(|item| item.span.start == func.span.start && item.span.end == item_end)?;
            let slime_syntax::ast::ItemKind::Fn(decl) = &item.kind else {
                return None;
            };
            let body = decl.body.as_ref()?;
            if !item.attrs.is_empty()
                || !decl.generics.is_empty()
                || !module.attrs.is_empty()
                || first < body.span.start as usize
                || change_end > body.span.end as usize
            {
                return None;
            }
            lower_closed_leaf(module, item, func)
        };
        let (linked, old_messages) = isolated(syntax, end, old_end)?;
        if linked != *func
            || old_messages
                .iter()
                .any(|(span, text)| mir.assertion_messages.get(span) != Some(text))
        {
            return None;
        }
        // The parser can include preceding imports up to the previous brace.
        // The byte diff is already confined to this one function body.
        let index = syntax
            .items
            .iter()
            .position(|item| item.span.start == func.span.start)?;
        let edit = slime_syntax::reparse_module_range(syntax, old, &new)?;
        if !edit.old_items.contains(&index)
            || edit.new_item_count != edit.old_items.len()
            || edit.byte_delta != delta
        {
            return None;
        }
        let (replacement, messages) = isolated(syntax, updated_end, new_end)?;
        if replacement.ret_ty != func.ret_ty
            || replacement.param_count != func.param_count
            || replacement.locals.len() != func.locals.len()
            || replacement
                .locals
                .iter()
                .zip(&func.locals)
                .any(|(new, old)| {
                    let mut expected = old.clone();
                    expected.span = new.span;
                    *new != expected
                })
        {
            return None;
        }
        Some(LeafPlan::Function(Box::new(FunctionPlan {
            fid: func.id,
            replaced: func.span,
            updated_end,
            old_messages,
            replacement,
            messages,
            module,
        })))
    })();
    let Some(plan) = plan else {
        return PatchResult::Unmodified {
            files,
            transient: is_incomplete_source(id, edition, &new),
        };
    };
    match plan {
        LeafPlan::Release {
            fid,
            first,
            updated_end,
        } => {
            let Some(old) = sources.get(id).map(|file| file.source()) else {
                return PatchResult::Unmodified {
                    files,
                    transient: is_incomplete_source(id, edition, &new),
                };
            };
            match patch_release(mir, fid, edition, old, &new, first, updated_end) {
                Ok(()) => {
                    if sources.replace_source(id, new).is_none() {
                        return PatchResult::Mutated;
                    }
                    inputs.syntax = None;
                    inputs.files = files;
                    PatchResult::Applied(fid, path)
                }
                Err(PatchError::Unmodified) => PatchResult::Unmodified {
                    files,
                    transient: is_incomplete_source(id, edition, &new),
                },
                Err(PatchError::Mutated) => PatchResult::Mutated,
            }
        }
        LeafPlan::Function(plan) => {
            let FunctionPlan {
                fid,
                replaced,
                updated_end,
                old_messages,
                replacement,
                messages,
                module,
            } = *plan;
            // Exclude the independently re-lowered body from suffix relocation.
            mir.functions[fid.index()] = replacement;
            for span in old_messages.keys() {
                mir.assertion_messages.remove(span);
            }
            if relocate_suffix(mir, replaced, updated_end, Some(fid)).is_none() {
                return PatchResult::Mutated;
            }
            for (span, text) in messages {
                if mir.assertion_messages.insert(span, text).is_some() {
                    return PatchResult::Mutated;
                }
            }
            if sources.replace_source(id, new).is_none() {
                return PatchResult::Mutated;
            }
            inputs.syntax = Some(LeafSyntax {
                module,
                digest: hash,
                before_comments: None,
            });
            inputs.files = files;
            PatchResult::Applied(fid, path)
        }
    }
}

#[path = "watch_repair.rs"]
mod repair;

enum CheckReport {
    File(String),
    Package(crate::commands::PackageCheck),
}

impl CheckReport {
    fn shift(&mut self, file: FileId, old_end: u32, new_end: u32) -> Option<()> {
        let Self::Package(report) = self else { return None };
        for diagnostic in &mut report.diagnostics {
            let labels = diagnostic.labels.iter_mut().map(|label| &mut label.span);
            let fixes = diagnostic.suggestions.iter_mut().map(|fix| &mut fix.span);
            for span in labels.chain(fixes).filter(|span| span.file == file) {
                // A span straddling the edit needs a fresh analysis.
                if span.end <= old_end && span.start < old_end {
                    continue;
                }
                span.start = span.start.checked_sub(old_end)?.checked_add(new_end)?;
                span.end = span.end.checked_sub(old_end)?.checked_add(new_end)?;
            }
        }
        Some(())
    }
}

struct WatchDb {
    db: slime_db::SlimeDb,
    file_id: FileId,
    path: String,
    package_name: Option<String>,
    entry_requires_main: bool,
    warnings: Vec<slime_diagnostics::Diagnostic>,
    json: bool,
}

#[derive(Clone)]
struct WatchFallback {
    path: String,
    package_name: String,
    entry_requires_main: bool,
    warnings: Vec<slime_diagnostics::Diagnostic>,
    json: bool,
}

impl WatchDb {
    fn from_fallback(cfg: WatchFallback, old_source: String, edition: slime_pkg::Edition) -> Option<Self> {
        if slime_lower::expand::source_may_use_custom_derives(&old_source) {
            return None;
        }
        let mut db = slime_db::SlimeDb::new();
        let rep = db.set_file_with_edition(
            cfg.path.clone(),
            old_source,
            slime_pkg::TargetKind::Native,
            edition,
        );
        if db.has_mod_items(rep.file) {
            return None;
        }
        Some(Self {
            db,
            file_id: rep.file,
            path: cfg.path,
            package_name: Some(cfg.package_name),
            entry_requires_main: cfg.entry_requires_main,
            warnings: cfg.warnings,
            json: cfg.json,
        })
    }

    fn apply_edit(
        &mut self,
        edit: VerifiedEdit,
        inputs: &mut Inputs,
        sources: &mut slime_diagnostics::SourceMap,
    ) -> Option<CheckReport> {
        if self.package_name.is_some()
            && slime_lower::expand::source_may_use_custom_derives(&edit.text)
        {
            return None;
        }
        let rep = self.db.set_file_for_watch(
            self.path.clone(),
            edit.text.clone(),
            slime_pkg::TargetKind::Native,
            edit.edition,
        );
        if self.package_name.is_some() && self.db.has_mod_items(rep.file) {
            return None;
        }
        let hir = self.db.hir(rep.file)?;
        if self.package_name.is_some() && (hir.has_secrets || hir.has_shader_operations) {
            return None;
        }
        if self.entry_requires_main
            && !hir.fns.values().any(|f| {
                f.owner.is_none() && f.trait_id.is_none() && !f.from_std && f.name == "main"
            })
        {
            return None;
        }
        if self
            .db
            .check_result(rep.file)
            .is_some_and(|c| !c.embed_requests.is_empty())
        {
            return None;
        }
        let mut diags = if self.package_name.is_some() {
            self.warnings.clone()
        } else {
            Vec::new()
        };
        if self.db.has_diagnostics(rep.file) {
            diags.extend(self.db.diagnostics(rep.file));
        }
        if !hir.imports.is_empty() {
            slime_hir::check_unresolved_imports(hir, &mut diags);
        }
        if diags
            .iter()
            .any(|d| d.severity == slime_diagnostics::Severity::Error)
        {
            return None;
        }
        if self.file_id != edit.id {
            for d in &mut diags {
                for l in &mut d.labels {
                    if l.span.file == self.file_id {
                        l.span.file = edit.id;
                    }
                }
                for s in &mut d.suggestions {
                    if s.span.file == self.file_id {
                        s.span.file = edit.id;
                    }
                }
            }
        }
        sources.replace_source(edit.id, edit.text)?;
        inputs.files = edit.files;
        let rendered = crate::commands::render_mapped_diags(sources, &diags, self.json);
        let report = match &self.package_name {
            None if self.json => format!(r#"{{"ok":true,"diagnostics":{rendered}}}"#),
            Some(name) if self.json => format!(
                r#"{{"ok":true,"package":"{}","packages":1,"diagnostics":{rendered}}}"#,
                json_escape(name)
            ),
            _ => rendered,
        };
        Some(CheckReport::File(report))
    }
}

struct Checked {
    inputs: Inputs,
    sources: slime_diagnostics::SourceMap,
    package: Option<slime_mir::Module>,
    report: CheckReport,
    calls: signature::CallSites,
    overlay: Option<signature::Overlay>,
    watch_db: Option<WatchDb>,
    watch_fallback: Option<WatchFallback>,
}

#[path = "watch_signature.rs"]
mod signature;

impl Checked {
    fn render(&self, json: bool) -> String {
        match &self.report {
            CheckReport::File(text) => text.clone(),
            CheckReport::Package(package) => package.watch_report(&self.sources, json),
        }
    }

    fn try_watch_fallback(&mut self, files: Snapshot, old_src: String) -> PatchOutcome {
        let Some(cfg) = self.watch_fallback.clone() else {
            return PatchOutcome::Failed;
        };
        let Some(next_edit) = VerifiedEdit::read(&self.inputs, files, None) else {
            return PatchOutcome::Failed;
        };
        let Some(mut wdb) = WatchDb::from_fallback(cfg, old_src, next_edit.edition) else {
            return PatchOutcome::Failed;
        };
        let Some(report) = wdb.apply_edit(next_edit, &mut self.inputs, &mut self.sources) else {
            return PatchOutcome::Failed;
        };
        self.package = None;
        self.calls = Default::default();
        self.overlay = None;
        self.watch_fallback = None;
        self.watch_db = Some(wdb);
        self.report = report;
        PatchOutcome::Applied
    }
}

impl Revision for Checked {
    fn rejection(&self, json: bool) -> Option<String> {
        let diagnostics = self.overlay.as_ref()?.diagnostics();
        (!diagnostics.is_empty())
            .then(|| crate::commands::render_mapped_diags(&self.sources, &diagnostics, json))
    }

    fn into_inputs(self) -> Inputs {
        self.inputs
    }
    fn inputs(&self) -> &Inputs {
        &self.inputs
    }
    fn patch(&mut self, mut files: Snapshot, watcher: Option<&mut Notifications>) -> PatchOutcome {
        let Some(mir) = self.package.as_mut() else {
            let Some(wdb) = self.watch_db.as_mut() else {
                return PatchOutcome::Failed;
            };
            let Some(edit) = VerifiedEdit::read(&self.inputs, files, None) else {
                return PatchOutcome::Failed;
            };
            let Some(report) = wdb.apply_edit(edit, &mut self.inputs, &mut self.sources) else {
                return PatchOutcome::Failed;
            };
            self.report = report;
            return PatchOutcome::Applied;
        };
        if let Some(overlay) = self.overlay.as_mut() {
            let edited = overlay.definition_edited(&self.inputs, &files);
            if !overlay.at_original(&files) {
                // Only a change to the defining file can also be a new
                // signature edit relative to the last verified program.
                let retry = edited.then(|| files.clone());
                if overlay
                    .repair_batch(&mut self.inputs, &mut self.sources, files, watcher)
                    .is_some()
                {
                    if overlay.at_original(&self.inputs.files) {
                        self.overlay = None;
                    }
                    return PatchOutcome::Applied;
                }
                let Some(next) = retry else {
                    return PatchOutcome::Failed;
                };
                files = next;
            }
            let Some(overlay) = self.overlay.take() else {
                return PatchOutcome::Failed;
            };
            if overlay.restore(&mut self.inputs, &mut self.sources).is_none() {
                return PatchOutcome::Failed;
            }
            if files == self.inputs.files {
                return PatchOutcome::Applied;
            }
        }
        let Some(edit) = VerifiedEdit::read(&self.inputs, files, None) else {
            return PatchOutcome::Failed;
        };
        let id = edit.id;
        let Some(old) = self.sources.get(id).map(|file| file.source()) else {
            return PatchOutcome::Failed;
        };
        let new = edit.text.as_str();
        let leading = leading_line(old, new);
        if let Some((start, end)) = leading {
            if relocate_suffix(mir, Span::new(id.0, 0, start), end, None).is_none()
                || self.calls.shift(id, start, end).is_none()
                || self.report.shift(id, start, end).is_none()
            {
                return PatchOutcome::Failed;
            }
        }
        if leading.is_some() || trailing_comment(id, edit.edition, old, new) {
            if let Some(cache) = self.inputs.syntax.as_mut() {
                cache.defer_comment(id, old);
            }
            if self.sources.replace_source(id, edit.text).is_none() {
                return PatchOutcome::Failed;
            }
            self.inputs.files = edit.files;
            return PatchOutcome::Applied;
        }
        if let Some(required) = self.calls.required_arguments(id, edit.edition, old, new, mir) {
            self.overlay = Some(signature::Overlay::new(
                required,
                edit.path,
                edit.hash,
                std::mem::replace(&mut self.inputs.files, edit.files),
                id,
                old.to_owned(),
            ));
            if self.sources.replace_source(id, edit.text).is_none() {
                return PatchOutcome::Failed;
            }
            return PatchOutcome::Applied;
        }
        // Closed scalar replacements have no calls. All other call
        // spans are either before the change or in its unchanged tail.
        let old_source = self.watch_fallback.is_some().then(|| old.to_owned());
        if old.len() != new.len() {
            let suffix = old
                .bytes()
                .rev()
                .zip(new.bytes().rev())
                .take_while(|(x, y)| x == y)
                .count();
            let (Ok(old_end), Ok(new_end)) = (
                (old.len() - suffix).try_into(),
                (new.len() - suffix).try_into(),
            ) else {
                return match old_source {
                    Some(src) => self.try_watch_fallback(edit.files, src),
                    None => PatchOutcome::Failed,
                };
            };
            if self.calls.shift(id, old_end, new_end).is_none()
                || self.report.shift(id, old_end, new_end).is_none()
            {
                return match old_source {
                    Some(src) => self.try_watch_fallback(edit.files, src),
                    None => PatchOutcome::Failed,
                };
            }
        }
        match patch_revision(
            &mut self.inputs,
            &mut self.sources,
            mir,
            edit,
            WatchMode::Check,
        ) {
            PatchResult::Applied(_, _) => PatchOutcome::Applied,
            PatchResult::Unmodified { files, .. } => match old_source {
                Some(src) => self.try_watch_fallback(files, src),
                None => PatchOutcome::Failed,
            },
            PatchResult::Mutated => PatchOutcome::Failed,
        }
    }
}

#[cfg(test)]
#[path = "watch_leaf_tests.rs"]
mod leaf_tests;

#[test]
fn test_leaf_resettles_a_write_completed_between_snapshot_and_patch() {
    use std::fs;
    use std::io::Write;

    let root = std::env::temp_dir().join(format!("slime-watch-resettle-{}", std::process::id()));
    fs::create_dir_all(root.join("src")).expect("fixture");
    let root = root.canonicalize().expect("canonical package");
    fs::write(root.join("slime.toml"), "[package]\nname = \"leaf\"\n").expect("manifest");
    let path = root.join("src/lib.slime");
    fs::write(&path, "pub fn price() -> i32 { 1 }").expect("initial source");
    let mut pkg = slime_pkg::compile_package(&root, &Default::default()).expect("compile");
    let mut inputs = Inputs::package(&pkg, false).expect("inputs");
    let mut watcher = Notifications::new(&inputs);

    // Reproduce an in-place truncate, partial save, and close after the
    // watcher's stability scan but before the test patch reads the file.
    let mut writer = fs::File::create(&path).expect("truncate");
    let empty = inputs.snapshot();
    writer.write_all(b"pub fn price() -> i32 { ").expect("prefix");
    let partial = inputs.snapshot();
    writer.write_all(b"2 }").expect("finish");
    drop(writer);
    let complete = inputs.snapshot();
    let edit = VerifiedEdit::read(&inputs, empty, Some(&mut watcher)).expect("retry truncation");
    assert_eq!(edit.files, complete);
    let edit = VerifiedEdit::read(&inputs, partial.clone(), Some(&mut watcher)).expect("retry draft");
    assert_eq!(edit.files, complete);

    // A second changed input invalidates the one-file patch, even when the
    // hint and the completed file on their own describe a supported edit.
    let extra = root.join("src/extra.slime");
    fs::write(&extra, "fn extra() {}").expect("second input");
    assert!(VerifiedEdit::read(&inputs, partial, Some(&mut watcher)).is_none());
    fs::remove_file(extra).expect("remove second input");
    let id = edit.id;
    assert!(matches!(
        patch_revision(&mut inputs, &mut pkg.sources, &mut pkg.mir, edit, WatchMode::Test),
        PatchResult::Applied(_, _)
    ));
    assert_eq!(pkg.sources.get(id).expect("price").source(), "pub fn price() -> i32 { 2 }");
    assert_eq!(inputs.files, inputs.snapshot());
    fs::remove_dir_all(root).expect("clean fixture");
}

#[test]
fn leaf_patch_uses_verified_bytes_and_reconciliation_rejects_a_later_save() {
    use std::fs;

    let root = std::env::temp_dir().join(format!(
        "slime-watch-leaf-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir_all(root.join("src")).expect("package");
    fs::write(root.join("slime.toml"), "[package]\nname = \"leaf\"\n").expect("manifest");
    let path = root.join("src/lib.slime");
    fs::write(&path, "pub fn price() -> i32 { 1 }").expect("initial source");
    let mut pkg = slime_pkg::compile_package(&root, &Default::default()).expect("compile");
    let mut inputs = Inputs::package(&pkg, false).expect("inputs");

    fs::write(&path, "pub fn price() -> i32 { 2 }").expect("first save");
    let stale = inputs.snapshot();
    let verified = "pub fn price() -> i32 { 3 }";
    fs::write(&path, verified).expect("second save");
    assert!(VerifiedEdit::read(&inputs, stale, None).is_none());
    let edit = VerifiedEdit::read(&inputs, inputs.snapshot(), None).expect("matching digest");
    let id = edit.id;
    fs::write(&path, "pub fn price() -> i32 { 4 }").expect("concurrent save");
    assert!(matches!(
        patch_revision(
            &mut inputs,
            &mut pkg.sources,
            &mut pkg.mir,
            edit,
            WatchMode::Check,
        ),
        PatchResult::Applied(_, _)
    ));
    assert_eq!(pkg.sources.get(id).expect("patched leaf").source(), verified);
    assert_ne!(inputs.files, inputs.snapshot());
}

#[test]
fn v05_interpolation_uses_edition_aware_lexing() {
    let id = FileId(0);
    // In V05, nested quotes inside `{...}` stay inside a single string token;
    // in V04 default lexing, the first inner `"` terminates the string and fails.
    let interp_v05 = "pub fn msg() -> String { \"hi {\"x\"}\" }";
    let interp_with_comment = "pub fn msg() -> String { \"hi {\"x\"}\" } // note\n";
    let v04_lex = slime_syntax::lex_with_edition(id, interp_v05, slime_pkg::Edition::V04);
    let v05_lex = slime_syntax::lex_with_edition(id, interp_v05, slime_pkg::Edition::V05);
    assert_ne!(
        v04_lex.tokens.len(),
        v05_lex.tokens.len(),
        "control: V04 splits nested-quote V05 interpolation into separate tokens"
    );
    // Passing control: valid V05 file is complete.
    assert!(!is_incomplete_source(
        id,
        slime_pkg::Edition::V05,
        "pub fn price() -> i32 { 42 }\n"
    ));
    // Valid V05 interpolation with trailing comment must be recognized under V05.
    assert!(!is_incomplete_source(id, slime_pkg::Edition::V05, interp_v05));
    assert!(trailing_comment(
        id,
        slime_pkg::Edition::V05,
        interp_v05,
        interp_with_comment
    ));
    // A V05-only nested quote inside a string with an unclosed `{` fails under V05 lexing
    // while V04 accepts it as an ordinary string literal.
    let unclosed_v05 = "pub fn msg() -> String { \"hi {x\" }\n";
    let unclosed_v04_lex =
        slime_syntax::lex_with_edition(id, unclosed_v05, slime_pkg::Edition::V04);
    assert!(!unclosed_v04_lex.diagnostics.has_errors());
    assert!(is_incomplete_source(
        id,
        slime_pkg::Edition::V05,
        unclosed_v05
    ));
}

// Restrict prefix changes to ordinary, complete, non-doc comment lines.
// Everything after the line must be byte-for-byte identical.
fn leading_line(old: &str, new: &str) -> Option<(u32, u32)> {
    fn split(text: &str) -> Option<(u32, &str)> {
        let Some(comment) = text.strip_prefix("//") else {
            return Some((0, text));
        };
        if comment.starts_with(['/', '!']) {
            return Some((0, text));
        }
        let (line, rest) = comment.split_once('\n')?;
        if line.contains('\r') {
            return None;
        }
        Some(((text.len() - rest.len()).try_into().ok()?, rest))
    }
    let (a, left) = split(old)?;
    let (b, right) = split(new)?;
    (left == right && (a > 0 || b > 0)).then_some((a, b))
}

fn trailing_comment(id: FileId, edition: slime_pkg::Edition, old: &str, new: &str) -> bool {
    let (short, long) = if old.len() <= new.len() {
        (old, new)
    } else {
        (new, old)
    };
    let Some(suffix) = long.strip_prefix(short) else {
        return false;
    };
    let Some(comment) = suffix
        .trim_start_matches([' ', '\n', '\t', '\r'])
        .strip_prefix("//")
    else {
        return false;
    };
    if comment.starts_with(['/', '!']) || comment.trim_end().contains(['\r', '\n']) {
        return false;
    }
    let a = lex_with_edition(id, short, edition);
    let b = lex_with_edition(id, long, edition);
    !a.diagnostics.has_errors()
        && !b.diagnostics.has_errors()
        && a.tokens.len() == b.tokens.len()
        && a.tokens
            .iter()
            .zip(&b.tokens)
            .take(a.tokens.len().saturating_sub(1))
            .all(|(a, b)| a == b)
}

pub(crate) fn check(file: &str, locked: bool, offline: bool, json: bool, stdin: bool) -> Result<i32, String> {
    use crate::commands::{
        file_diagnostics, render_mapped_diags, resolve_package_dir,
    };
    use slime_pkg::{compile_package_tracking_calls, CompilePkgOptions, TargetKind};
    let compile = || {
        let mut sources = slime_diagnostics::SourceMap::new();
        if let Some(root) = resolve_package_dir(file) {
            let opts = CompilePkgOptions {
                target: TargetKind::Native,
                profile: slime_lower::BuildProfile::Dev,
                locked,
                offline,
                ..Default::default()
            };
            let mut index = slime_check::DirectCalls::default();
            let pkg = compile_package_tracking_calls(&root, &opts, &mut sources, &mut index)
                .map_err(|diags| render_mapped_diags(&sources, &diags, json))?;
            let inputs = Inputs::package(&pkg, locked)?;
            let calls = signature::CallSites::new(index, &pkg);
            let watch_fallback = (!locked
                && !pkg.mir.contains_secrets
                && pkg.mir.embedded_assets.is_empty()
                && !pkg.hir.has_shader_operations
                && pkg.graph.packages.len() == 1
                && inputs.patchable.len() == 1)
                .then(|| {
                    let rp = pkg.graph.packages.values().next()?;
                    if !rp.deps.is_empty() {
                        return None;
                    }
                    let entry_requires_main = (rp.manifest.lib.is_none()
                        && !rp.manifest.bins.is_empty())
                        || rp
                            .entry_file
                            .file_name()
                            .is_some_and(|n| n == "main.slime");
                    Some(WatchFallback {
                        path: rp.entry_file.to_string_lossy().into_owned(),
                        package_name: pkg.graph.root_name.clone(),
                        entry_requires_main,
                        warnings: pkg.graph.warnings.clone(),
                        json,
                    })
                })
                .flatten();
            let report = CheckReport::Package(crate::commands::PackageCheck::new(&pkg));
            Ok(Checked {
                inputs,
                sources,
                calls,
                overlay: None,
                package: Some(pkg.mir),
                report,
                watch_db: None,
                watch_fallback,
            })
        } else {
            let source = crate::source_watch::read_watched_text(file)?;
            let edition = Manifest::source_edition(Path::new(file))?;
            let (diags, db, id) = file_diagnostics(file, &source, edition);
            let mut inputs = Inputs::single(file, &source, edition, db.verified_mir(id))?;
            inputs.track_requests(db.check_result(id));
            sources.add_file(file, source);
            slime_hir::register_std_sources(&mut sources);
            let diagnostics = render_mapped_diags(&sources, &diags, json);
            if diags
                .iter()
                .any(|d| d.severity == slime_diagnostics::Severity::Error)
            {
                return Err(diagnostics);
            }
            let report = if json {
                format!(r#"{{"ok":true,"diagnostics":{diagnostics}}}"#)
            } else {
                diagnostics
            };
            let has_assets = db
                .check_result(id)
                .is_some_and(|c| !c.embed_requests.is_empty());
            Ok(Checked {
                inputs,
                sources,
                calls: Default::default(),
                overlay: None,
                package: None,
                report: CheckReport::File(report),
                watch_db: (!has_assets).then_some(WatchDb {
                    db,
                    file_id: id,
                    path: file.to_owned(),
                    package_name: None,
                    entry_requires_main: false,
                    warnings: Vec::new(),
                    json,
                }),
                watch_fallback: None,
            })
        }
    };
    let mode = if stdin { Mode::Stdin } else { Mode::Check };
    run(file, json, mode, compile, |checked, _, summary| {
        *summary = checked.render(json);
        Ok(0)
    })
}
