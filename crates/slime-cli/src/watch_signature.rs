//! Reuse the argument bindings from a previously successful package check.
//! Appending required read-only scalars cannot change how any old argument
//! binds or what any caller returns. Every existing direct call lacks the
//! complete new suffix. All other changes go through normal compilation.
use super::{lower_closed_leaf, repair, Inputs, Notifications, Snapshot};
use slime_diagnostics::{Diagnostic, FileId, SourceMap, Span};
use slime_syntax::ast::{Expr, ExprKind, FnItem, Item, ItemKind, Param, ParamMode, TypeExpr};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct CallSites(HashMap<String, slime_check::DirectSites>);

impl CallSites {
    pub(super) fn new(index: slime_check::DirectCalls, pkg: &slime_pkg::CompiledPackage) -> Self {
        if pkg
            .lockfile
            .packages
            .iter()
            .any(|p| p.trusted || p.git_rev.is_some() || p.ed25519_sig.is_some())
            || pkg.hir.has_secrets
            || pkg.hir.has_shader_operations
            || pkg.gpu.is_some()
            || !pkg.check.diagnostics.is_empty()
            || !pkg.hir.diagnostics.is_empty()
        {
            return Self::default();
        }
        let mut unique = HashMap::new();
        for (name, sites) in index.into_named_sites().filter_map(|(id, sites)| {
            let f = pkg.hir.fns.get(&id)?;
            if f.owner.is_some()
                || f.trait_id.is_some()
                || !f.generics.is_empty()
                || !f.needs.is_empty()
            {
                return None;
            }
            Some((pkg.hir.def(id)?.name.clone(), sites))
        }) {
            if unique.insert(name, sites).is_some() {
                return Self::default();
            }
        }
        Self(unique)
    }

    pub(super) fn shift(&mut self, file: FileId, from: u32, to: u32) -> Option<()> {
        for site in self
            .0
            .values_mut()
            .flat_map(|calls| &mut calls.spans)
            .filter(|s| s.file == file && s.end > from)
        {
            site.start = site.start.checked_sub(from)?.checked_add(to)?;
            site.end = site.end.checked_sub(from)?.checked_add(to)?;
        }
        Some(())
    }

    pub(super) fn required_arguments(
        &self,
        file: FileId,
        edition: slime_pkg::Edition,
        old: &str,
        new: &str,
        mir: &slime_mir::Module,
    ) -> Option<Required> {
        let first = old.bytes().zip(new.bytes()).position(|(x, y)| x != y)?;
        let f = mir.functions.iter().find(|f| {
            f.span.file == file.0 && f.span.start as usize <= first && first < f.span.end as usize
        })?;
        let calls = self.0.get(&f.name)?;
        let start = f.span.start as usize;
        if old.get(start..first)?.contains('{') || calls.spans.is_empty() {
            return None;
        }
        let end = f.span.end as usize;
        let next = new.len().checked_sub(old.len().checked_sub(end)?)?;
        if old.get(end..)? != new.get(next..)? {
            return None;
        }
        let before = slime_syntax::parse_with_edition(file, old, edition);
        let after = slime_syntax::parse_with_edition(file, new, edition);
        if !before.diagnostics.is_empty()
            || !after.diagnostics.is_empty()
            || !before.module.attrs.is_empty()
            || !after.module.attrs.is_empty()
            || before.module.items.len() != after.module.items.len()
        {
            return None;
        }
        let i = before
            .module
            .items
            .iter()
            .position(|it| it.span.start == f.span.start && it.span.end == f.span.end)?;
        let a = &before.module.items[i];
        let b = after.module.items.get(i)?;
        let prior = plain_function(a, old)?;
        let changed = plain_function(b, new)?;
        if scalar_type(old, prior.ret.as_ref()?)? != scalar_type(new, changed.ret.as_ref()?)?
            || a.vis != b.vis
            || a.span.start != b.span.start
            || b.span.end as usize != next
            || prior.name != changed.name
            || !changed.params.starts_with(&prior.params)
            || changed.params.len() <= prior.params.len()
        {
            return None;
        }
        let (old_fn, _) = lower_closed_leaf(&before.module, a, f)?;
        let (new_fn, _) = lower_closed_leaf(&after.module, b, f)?;
        if old_fn != *f || new_fn.ret_ty != f.ret_ty || new_fn.param_count != changed.params.len() {
            return None;
        }
        let mut sites = Vec::with_capacity(calls.spans.len());
        for (index, &call) in calls.spans.iter().enumerate() {
            let mut site = call;
            if site.file == file && site.end > f.span.start {
                site.start = site
                    .start
                    .checked_sub(f.span.end)?
                    .checked_add(b.span.end)?;
                site.end = site.end.checked_sub(f.span.end)?.checked_add(b.span.end)?;
            }
            sites.push((site, calls.spelling(index, &f.name).to_owned()));
        }
        Some(Required {
            sites,
            suffix: changed.params[prior.params.len()..].to_vec(),
        })
    }
}

pub(super) struct Required {
    sites: Vec<(Span, String)>,
    suffix: Vec<Param>,
}

// Keep the verified module and its call index at the original revision.
// A check-only overlay may advance through any number of partial fixes.
// No executable or test runner can consume a module from this overlay.
pub(super) struct Overlay {
    required: Required,
    signature: PathBuf,
    extended: blake3::Hash,
    reversed: Option<Vec<Diagnostic>>,
    original: Snapshot,
    definition: (FileId, String),
    caller_sources: HashMap<FileId, String>,
    bindings: Vec<Binding>,
    by_file: HashMap<FileId, Vec<(usize, Span)>>,
}

// Always in the original checker's traversal order. A call can supply
// every required argument and still have type errors.
enum Binding {
    Missing(Span),
    Checked {
        arguments: Span,
        edition: slime_pkg::Edition,
        diagnostics: Vec<Diagnostic>,
    },
}

struct FileRepair {
    file: FileId,
    edition: slime_pkg::Edition,
    after: String,
    repairs: Vec<repair::Repair>,
}

enum Batch {
    Complete(Vec<FileRepair>),
    Partial(Vec<FileRepair>),
}

fn whole_file_direction(
    sites: &[(usize, Span)],
    bindings: &[Binding],
    expected: Option<bool>,
    repairs: &[repair::Repair],
) -> Option<bool> {
    let supplied = !repairs.is_empty();
    let valid_sites = (!supplied || repairs.len() == sites.len())
        && sites
            .iter()
            .all(|(i, _)| matches!(bindings[*i], Binding::Missing(_)) == supplied);
    (expected.is_none_or(|dir| dir == supplied) && valid_sites).then_some(supplied)
}

// Notifications can coalesce, arrive late, or concern an unrelated path.
// Always compare the full snapshot, including after a timeout. A stale wake
// must neither end the batch nor renew its deadline.
fn wait_for_change(
    inputs: &Inputs,
    before: &Snapshot,
    events: &mut Notifications,
    deadline: Instant,
) -> Option<Snapshot> {
    loop {
        if let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            events.receive(inputs, remaining);
        }
        // A coalesced write can finish during validation or as the wait
        // expires. Even an expired wait owes the caller one final snapshot.
        let files = inputs.snapshot();
        if files != *before {
            return Some(files);
        }
        if Instant::now() >= deadline {
            return None;
        }
    }
}

impl Overlay {
    pub(super) fn new(
        required: Required,
        signature: PathBuf,
        extended: blake3::Hash,
        original: Snapshot,
        file: FileId,
        source: String,
    ) -> Self {
        let mut by_file = HashMap::<_, Vec<_>>::new();
        for (index, &(site, _)) in required.sites.iter().enumerate() {
            by_file.entry(site.file).or_default().push((index, site));
        }
        for sites in by_file.values_mut() {
            // Insertions occur at closing delimiters, innermost first.
            sites.sort_unstable_by_key(|(_, site)| site.end);
        }
        Self {
            by_file,
            bindings: required
                .sites
                .iter()
                .map(|(site, _)| Binding::Missing(*site))
                .collect(),
            required,
            signature,
            extended,
            reversed: None,
            original,
            definition: (file, source),
            caller_sources: HashMap::new(),
        }
    }

    pub(super) fn restore(self, inputs: &mut Inputs, sources: &mut SourceMap) -> Option<()> {
        inputs.files = self.original;
        // Caller baselines for the defining file already contain the new
        // signature. Roll back to the linked definition in one step.
        for (file, text) in self.caller_sources {
            if file != self.definition.0 {
                sources.replace_source(file, text)?;
            }
        }
        sources.replace_source(self.definition.0, self.definition.1)
    }

    pub(super) fn definition_edited(&self, inputs: &Inputs, files: &Snapshot) -> bool {
        files.get(&self.signature) != inputs.files.get(&self.signature)
    }

    pub(super) fn at_original(&self, files: &Snapshot) -> bool {
        self.original == *files
    }

    // When callers and the definition are in distinct files, the definition
    // can be undone first. Every supplied suffix is then unexpected. Check
    // the literals without a parameter type before reporting those errors.
    fn check_reverse(&mut self, inputs: &Inputs, sources: &SourceMap) -> Option<()> {
        self.reversed = None;
        if inputs.files.get(&self.signature) != self.original.get(&self.signature) {
            return Some(());
        }
        let mut errors = Vec::new();
        for (binding, (_, name)) in self.bindings.iter().zip(&self.required.sites) {
            if let Binding::Checked {
                arguments, edition, ..
            } = binding
            {
                let source = sources.get(arguments.file)?.source();
                errors.extend(repair::unexpected(*arguments, source, *edition, name)?);
            }
        }
        self.reversed = Some(errors);
        Some(())
    }

    // A workspace-wide rewrite transitions whole files. Once any file
    // contains a mix of old and new calls, report the partial result.
    fn between_files(&self) -> bool {
        let mut changed = 0;
        for sites in self.by_file.values() {
            let supplied = sites
                .iter()
                .filter(|(i, _)| matches!(self.bindings[*i], Binding::Checked { .. }))
                .count();
            if supplied == sites.len() {
                changed += 1;
            } else if supplied != 0 {
                return false;
            }
        }
        changed > 0 && changed < self.by_file.len()
    }

    // A repair only inserts arguments into the draft. A shorter caller
    // may be between truncate and write, even across two matching scans.
    fn short_caller(&self, inputs: &Inputs, sources: &SourceMap, files: &Snapshot) -> bool {
        inputs.patchable.iter().any(|(path, &(file, _))| {
            if files.get(path) == inputs.files.get(path) || !self.by_file.contains_key(&file) {
                return false;
            }
            let Some(source) = sources.get(file) else {
                return false;
            };
            let draft = self
                .caller_sources
                .get(&file)
                .map_or(source.source(), String::as_str);
            std::fs::metadata(path).map_or(true, |m| m.len() < draft.len() as u64)
        })
    }

    // Only a verified whole-file transition in the original direction
    // restarts the quiet period. Each caller file can do that at most once.
    pub(super) fn repair_batch(
        &mut self,
        inputs: &mut Inputs,
        sources: &mut SourceMap,
        files: Snapshot,
        watcher: Option<&mut Notifications>,
    ) -> Option<()> {
        self.repair_batch_since(inputs, sources, files, watcher, Instant::now())
    }

    fn repair_batch_since(
        &mut self,
        inputs: &mut Inputs,
        sources: &mut SourceMap,
        mut files: Snapshot,
        mut watcher: Option<&mut Notifications>,
        mut quiet_since: Instant,
    ) -> Option<()> {
        const SINGLE_FILE: Duration = Duration::from_millis(75);
        const MULTI_FILE: Duration = Duration::from_millis(250);
        let mut callers = 0;
        let mut adding = None;
        let mut final_read = false;
        let mut renewed = std::collections::BTreeSet::new();
        let mut deadline = quiet_since + SINGLE_FILE;
        while files != inputs.files {
            let batch = match self.validate_batch(inputs, sources, &files) {
                Batch::Complete(batch) => batch,
                Batch::Partial(valid) => {
                    // A file may have been truncated between hashing and reading.
                    // Retry a newer snapshot only. Never accept stale bytes.
                    let writing = watcher.is_some() && self.short_caller(inputs, sources, &files);
                    if writing {
                        // A snapshot can include both newly completed callers and
                        // another caller mid-write. Reuse validate_batch's valid
                        // entries and renew once per whole-file caller transition
                        // in a single consistent direction, so repeated
                        // truncations or partial/reverse edits cannot prolong it.
                        let mut batch_dir = adding;
                        let mut progressed = Vec::new();
                        let mut direction_ok = true;
                        for entry in &valid {
                            let Some(sites) = self.by_file.get(&entry.file) else {
                                continue;
                            };
                            if renewed.contains(&entry.file) {
                                continue;
                            }
                            let Some(dir) = whole_file_direction(
                                sites,
                                &self.bindings,
                                batch_dir,
                                &entry.repairs,
                            ) else {
                                if batch_dir.is_some()
                                    && whole_file_direction(
                                        sites,
                                        &self.bindings,
                                        None,
                                        &entry.repairs,
                                    )
                                    .is_some()
                                {
                                    direction_ok = false;
                                }
                                continue;
                            };
                            batch_dir = Some(dir);
                            progressed.push(entry.file);
                        }
                        if direction_ok && !progressed.is_empty() {
                            renewed.extend(progressed);
                            quiet_since = Instant::now();
                            final_read = false;
                            deadline = quiet_since + MULTI_FILE;
                        } else if callers < 2 {
                            let pending = inputs.patchable.iter().filter(|(path, (file, _))| {
                                self.by_file.contains_key(file)
                                    && files.get(*path) != inputs.files.get(*path)
                            });
                            if pending.take(2 - callers).count() + callers >= 2 {
                                deadline = quiet_since + MULTI_FILE;
                            }
                        }
                    }
                    // Several notifications can describe the same partial save
                    // (truncate, prefix, complete file). A retry for a prefix must
                    // not consume the last read of the completed caller. Allow
                    // exactly one last reconciliation once the deadline expires.
                    if final_read {
                        return None;
                    }
                    final_read = Instant::now() >= deadline;
                    let mut latest = inputs.snapshot();
                    if writing && !final_read && latest == files {
                        latest = wait_for_change(inputs, &files, watcher.as_deref_mut()?, deadline)?;
                    }
                    if latest == files || latest == inputs.files {
                        return None;
                    }
                    files = latest;
                    continue;
                }
            };
            let batch_files: Vec<_> = batch
                .iter()
                .filter(|entry| self.by_file.contains_key(&entry.file))
                .map(|entry| entry.file)
                .collect();
            let advanced = self.apply(sources, batch, &mut adding)?;
            if advanced > 0 {
                renewed.extend(batch_files);
            }
            inputs.files = files;
            let Some(events) = watcher.as_deref_mut() else {
                // The stdin client already specified the batch boundary.
                break;
            };
            if advanced == 0 || !self.between_files() {
                break;
            }
            // One changed file could be an ordinary partial fix. After a
            // second file advances the same rewrite, allow one full watcher
            // polling interval for a stalled writer. Completion never waits.
            callers += advanced;
            quiet_since = Instant::now();
            final_read = false;
            deadline = quiet_since + if callers > 1 { MULTI_FILE } else { SINGLE_FILE };
            // The first hint may cover only one of several completed writes.
            // Reconcile immediately, then wake on writes instead of repeatedly
            // hashing the project while the editor is idle.
            files = inputs.snapshot();
            if files == inputs.files {
                let Some(next) = wait_for_change(inputs, &files, events, deadline) else {
                    break;
                };
                files = next;
            }
        }
        self.check_reverse(inputs, sources)
    }

    fn validate_file(
        &self,
        inputs: &Inputs,
        sources: &SourceMap,
        path: &std::path::Path,
        expected: Option<blake3::Hash>,
    ) -> Option<FileRepair> {
        let &(file, edition) = inputs.patchable.get(path)?;
        let after = String::from_utf8(inputs.read(path)?).ok()?;
        if expected != Some(blake3::hash(after.as_bytes())) {
            return None;
        }
        let Some(sites) = self.by_file.get(&file) else {
            if path != self.signature
                || (expected != Some(self.extended) && expected != *self.original.get(path)?)
            {
                return None;
            }
            return Some(FileRepair {
                file,
                edition,
                after,
                repairs: Vec::new(),
            });
        };
        // These spans are relative to the draft with the new signature
        // and the old calls, even for calls after the definition.
        let before = self
            .caller_sources
            .get(&file)
            .map_or(sources.get(file)?.source(), String::as_str);
        let repairs =
            repair::validate(file, edition, before, &after, sites, &self.required.suffix)?;
        Some(FileRepair {
            file,
            edition,
            after,
            repairs,
        })
    }

    // Compare each edited file with the original binding sites, never with
    // a previous repair. Stage the whole batch before committing any source.
    // On partial failure, retain already-validated files for deadline renewal.
    fn validate_batch(
        &self,
        inputs: &Inputs,
        sources: &SourceMap,
        files: &Snapshot,
    ) -> Batch {
        if files.len() != inputs.files.len() {
            return Batch::Partial(Vec::new());
        }
        let mut changes = Vec::new();
        for (path, expected) in files {
            let Some(previous) = inputs.files.get(path) else {
                return Batch::Partial(Vec::new());
            };
            if previous != expected {
                changes.push((path, *expected));
            }
        }
        if changes.is_empty() {
            return Batch::Complete(Vec::new());
        }
        let workers = inputs.source_workers.max(1);
        let width = changes.len().div_ceil(workers).max(1);
        let valid = std::thread::scope(|scope| {
            let validate = |batch: &[(&PathBuf, Option<blake3::Hash>)]| {
                batch
                    .iter()
                    .filter_map(|(path, expected)| self.validate_file(inputs, sources, path, *expected))
                    .collect::<Vec<_>>()
            };
            let mut batches = changes.chunks(width);
            let first = batches.next().unwrap_or_default();
            let mut jobs = Vec::new();
            let mut collected = Vec::new();
            for batch in batches {
                match std::thread::Builder::new().spawn_scoped(scope, move || validate(batch)) {
                    Ok(job) => jobs.push(job),
                    Err(_) => collected.extend(validate(batch)),
                }
            }
            collected.extend(validate(first));
            for job in jobs {
                if let Ok(part) = job.join() {
                    collected.extend(part);
                }
            }
            collected
        });
        if valid.len() == changes.len() {
            Batch::Complete(valid)
        } else {
            Batch::Partial(valid)
        }
    }

    fn apply(
        &mut self,
        sources: &mut SourceMap,
        batches: Vec<FileRepair>,
        adding: &mut Option<bool>,
    ) -> Option<usize> {
        let mut whole_files = true;
        let mut callers = 0;
        for FileRepair {
            file,
            edition,
            after,
            repairs,
        } in batches
        {
            let Some(sites) = self.by_file.get(&file) else {
                sources.replace_source(file, after)?;
                continue;
            };
            callers += 1;
            let direction = whole_file_direction(sites, &self.bindings, *adding, &repairs);
            whole_files &= direction.is_some();
            if adding.is_none() {
                *adding = Some(!repairs.is_empty());
            }
            let current = sources.get(file)?.source();
            self.caller_sources
                .entry(file)
                .or_insert_with(|| current.to_owned());
            // Shift in source order, retain checker order for diagnostics.
            let mut repairs = repairs.into_iter().peekable();
            let mut shift = 0u32;
            // A nested insertion shifts its parent's end but not its start.
            // Collapse completed children into their parent in closing order.
            let mut completed = Vec::<(Span, u32)>::new();
            for &(index, mut span) in sites {
                let mut start_shift = shift;
                while completed
                    .last()
                    .is_some_and(|(child, _)| child.end > span.start)
                {
                    let (child, prior) = completed.pop()?;
                    if child.start <= span.start {
                        return None;
                    }
                    start_shift = prior;
                }
                completed.push((span, start_shift));
                span.start = span.start.checked_add(start_shift)?;
                if let Some(mut repair) = repairs.next_if(|r| r.index == index) {
                    shift = shift.checked_add(repair.bytes)?;
                    span.end = span.end.checked_add(shift)?;
                    let name = &self.required.sites[index].1;
                    for param in repair.missing {
                        repair
                            .diagnostics
                            .push(slime_check::missing_argument(name, &param, span));
                    }
                    self.bindings[index] = Binding::Checked {
                        arguments: repair.inserted_args,
                        edition,
                        diagnostics: repair.diagnostics,
                    };
                } else {
                    span.end = span.end.checked_add(shift)?;
                    self.bindings[index] = Binding::Missing(span);
                }
            }
            if repairs.next().is_some() {
                return None;
            }
            sources.replace_source(file, after)?;
        }
        Some(if whole_files { callers } else { 0 })
    }

    pub(super) fn diagnostics(&self) -> Vec<Diagnostic> {
        if let Some(errors) = &self.reversed {
            return errors.clone();
        }
        let mut errors = Vec::new();
        for (binding, (_, name)) in self.bindings.iter().zip(&self.required.sites) {
            match binding {
                Binding::Missing(site) => {
                    for param in &self.required.suffix {
                        errors.push(slime_check::missing_argument(name, &param.name.name, *site));
                    }
                }
                Binding::Checked { diagnostics, .. } => errors.extend_from_slice(diagnostics),
            }
        }
        errors
    }
}

fn scalar_type<'a>(source: &'a str, ty: &TypeExpr) -> Option<&'a str> {
    let name = source.get(ty.span.start as usize..ty.span.end as usize)?;
    matches!(name, "i32" | "i64" | "u32" | "u64" | "bool").then_some(name)
}

// The isolated check cannot see package-level declarations. Exclude any
// expression whose resolution might depend on that missing context.
fn local_expr(expr: &Expr, f: &FnItem, source: &str) -> bool {
    match &expr.kind {
        ExprKind::Literal(_) => true,
        ExprKind::Path(_) => f.params.iter().any(|p| {
            source.get(expr.span.start as usize..expr.span.end as usize)
                == Some(p.name.name.as_str())
        }),
        ExprKind::Unary { expr, .. } => local_expr(expr, f, source),
        ExprKind::Binary { lhs, rhs, .. } => {
            local_expr(lhs, f, source) && local_expr(rhs, f, source)
        }
        _ => false,
    }
}

fn plain_function<'a>(item: &'a Item, source: &str) -> Option<&'a FnItem> {
    let ItemKind::Fn(f) = &item.kind else {
        return None;
    };
    let body = f.body.as_ref()?;
    if !body.stmts.is_empty()
        || !local_expr(body.tail.as_ref()?, f, source)
        || !item.attrs.is_empty()
        || !f.generics.is_empty()
        || f.needs.is_some()
        || f.from_clause.is_some()
        || f.where_clause.is_some()
        || f.params.iter().any(|p| {
            p.ty.as_ref()
                .and_then(|ty| scalar_type(source, ty))
                .is_none()
                || !p.attrs.is_empty()
                || p.mode != ParamMode::Read
                || p.is_self
                || p.refinement.is_some()
                || p.from_clause.is_some()
                || p.default.is_some()
        })
    {
        return None;
    }
    Some(f)
}

#[test]
fn retry_superseded_caller_bytes_but_reject_stable_unrelated_edits() {
    use std::fs;
    let edition = slime_pkg::Edition::V05;
    let path = std::env::temp_dir().join(format!("slime-repair-race-{}.slime", std::process::id()));
    let previous = "fn f() {}\nfn caller() { f() }";
    let draft = "fn f(x: i32) {}\nfn caller() { f() }";
    let fixed = "fn f(x: i32) {}\nfn caller() { f(7) }";
    let mut sources = SourceMap::new();
    let file = sources.add_file("caller.slime", draft);
    let parsed = slime_syntax::parse_with_edition(file, draft, edition);
    let ItemKind::Fn(function) = &parsed.module.items[0].kind else {
        panic!("missing fixture function")
    };
    let start = draft.rfind("f()").expect("fixture call");
    let required = Required {
        sites: vec![(Span::from_usize(file, start, start + 3), "f".into())],
        suffix: function.params.clone(),
    };
    let original = Snapshot::from([(path.clone(), Some(blake3::hash(previous.as_bytes())))]);
    let extended = blake3::hash(draft.as_bytes());
    let mut overlay = Overlay::new(
        required,
        path.clone(),
        extended,
        original,
        file,
        previous.into(),
    );
    let mut inputs = Inputs::default();
    inputs.patchable.insert(path.clone(), (file, edition));
    inputs.files.insert(path.clone(), Some(extended));

    // The editor has truncated the file when the batch is sampled, then
    // finished its write by the time the worker reads the caller.
    fs::File::create_new(&path).expect("create empty fixture");
    let stale = inputs.snapshot();
    let mut events = Notifications::new(&inputs);
    fs::write(&path, fixed).expect("finish save");
    // No time remains to wait for the final notification. The complete
    // caller is already on disk, and must be returned exactly once.
    let expired = Instant::now() - Duration::from_millis(300);
    let finished = wait_for_change(&inputs, &stale, &mut events, expired).expect("final caller");
    assert_eq!(finished[&path], Some(blake3::hash(fixed.as_bytes())));
    assert!(wait_for_change(&inputs, &finished, &mut events, expired).is_none());
    drop(events);
    // Simulate a slow first read without sleeping or changing the deadlines.
    let started = Instant::now() - Duration::from_millis(300);
    overlay
        .repair_batch_since(&mut inputs, &mut sources, stale, None, started)
        .expect("retry changed digest");
    assert_eq!(inputs.files, inputs.snapshot());
    assert!(overlay.diagnostics().is_empty());
    assert_eq!(sources.get(file).expect("caller").source(), fixed);

    fs::write(&path, fixed.replace("caller", "other")).expect("unrelated edit");
    let current = inputs.snapshot();
    assert!(overlay
        .repair_batch(&mut inputs, &mut sources, current, None)
        .is_none());
    // A deliberate truncation must still fall back to a fresh check.
    let mut watcher = Notifications::new(&inputs);
    fs::write(&path, "").expect("save an empty file");
    let empty = inputs.snapshot();
    assert!(overlay
        .repair_batch(&mut inputs, &mut sources, empty, Some(&mut watcher))
        .is_none());
    assert_eq!(inputs.files[&path], Some(blake3::hash(fixed.as_bytes())));
    assert_eq!(sources.get(file).expect("unchanged caller").source(), fixed);
    fs::remove_file(path).expect("clean fixture");
}

#[test]
fn slow_first_caller_renews_batch_window_once_while_second_is_truncated() {
    use std::fs;
    let edition = slime_pkg::Edition::V05;
    let root = std::env::temp_dir().join(format!(
        "slime-repair-renew-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir(&root).expect("fixture");
    let def_path = root.join("rates.slime");
    let first_path = root.join("first.slime");
    let second_path = root.join("second.slime");
    let old_def = "pub fn f() {}";
    let new_def = "pub fn f(x: i32) {}";
    let old_first = "fn first() { f(); f() }";
    let partial_first = "fn first() { f(7); f() }";
    let new_first = "fn first() { f(7); f(8) }";
    let old_second = "fn second() { f() }";
    let new_second = "fn second() { f(9) }";
    let make_overlay = |sources: &mut SourceMap| {
        let def_id = sources.add_file("rates.slime", new_def);
        let first_id = sources.add_file("first.slime", old_first);
        let second_id = sources.add_file("second.slime", old_second);
        let parsed = slime_syntax::parse_with_edition(def_id, new_def, edition);
        let ItemKind::Fn(function) = &parsed.module.items[0].kind else {
            panic!("missing fixture function")
        };
        let mut sites = Vec::new();
        for (id, text) in [(first_id, old_first), (second_id, old_second)] {
            for (start, _) in text.match_indices("f()") {
                sites.push((Span::from_usize(id, start, start + 3), "f".into()));
            }
        }
        let required = Required {
            sites,
            suffix: function.params.clone(),
        };
        let original = Snapshot::from([
            (def_path.clone(), Some(blake3::hash(old_def.as_bytes()))),
            (first_path.clone(), Some(blake3::hash(old_first.as_bytes()))),
            (second_path.clone(), Some(blake3::hash(old_second.as_bytes()))),
        ]);
        let extended = blake3::hash(new_def.as_bytes());
        let overlay = Overlay::new(required, def_path.clone(), extended, original, def_id, old_def.into());
        let mut inputs = Inputs::default();
        for (p, id) in [(&def_path, def_id), (&first_path, first_id), (&second_path, second_id)] {
            inputs.patchable.insert(p.clone(), (id, edition));
        }
        inputs.files = Snapshot::from([
            (def_path.clone(), Some(extended)),
            (first_path.clone(), Some(blake3::hash(old_first.as_bytes()))),
            (second_path.clone(), Some(blake3::hash(old_second.as_bytes()))),
        ]);
        (overlay, inputs, first_id, second_id)
    };
    let pause = |duration: Duration| {
        #[cfg(target_os = "macos")]
        {
            let start = Instant::now();
            while start.elapsed() < duration {
                std::thread::yield_now();
            }
        }
        #[cfg(not(target_os = "macos"))]
        std::thread::sleep(duration);
    };

    // Negative 1: partial intra-file repair (1 of 2 calls) must not renew.
    let mut sources = SourceMap::new();
    let (mut overlay, mut inputs, first_id, second_id) = make_overlay(&mut sources);
    fs::write(&def_path, new_def).expect("write def");
    fs::write(&first_path, partial_first).expect("partial first caller");
    fs::write(&second_path, "fn ").expect("truncate second caller");
    let mut watcher = Notifications::new(&inputs);
    let mixed = inputs.snapshot();
    let expired = Instant::now() - Duration::from_millis(260);
    std::thread::scope(|scope| {
        let path = second_path.clone();
        scope.spawn(move || {
            pause(Duration::from_millis(90));
            fs::write(path, new_second).expect("finish second caller");
        });
        assert!(overlay
            .repair_batch_since(&mut inputs, &mut sources, mixed, Some(&mut watcher), expired)
            .is_none());
    });

    // Positive: whole-file first caller renews once so a slow second caller finishes.
    fs::write(&first_path, new_first).expect("complete first caller");
    fs::write(&second_path, "fn ").expect("truncate second caller");
    let mixed = inputs.snapshot();
    let started = Instant::now() - Duration::from_millis(200);
    std::thread::scope(|scope| {
        let path = second_path.clone();
        scope.spawn(move || {
            pause(Duration::from_millis(90));
            fs::write(path, new_second).expect("finish second caller");
        });
        overlay
            .repair_batch_since(&mut inputs, &mut sources, mixed, Some(&mut watcher), started)
            .expect("renewed window preserves both callers");
    });
    assert!(overlay.diagnostics().is_empty());
    assert_eq!(sources.get(first_id).expect("first").source(), new_first);
    assert_eq!(sources.get(second_id).expect("second").source(), new_second);

    // Negative 2: mixed forward and reverse callers in one snapshot must not renew.
    let third_path = root.join("third.slime");
    let mut sources = SourceMap::new();
    let def_id = sources.add_file("rates.slime", new_def);
    let first_id = sources.add_file("first.slime", old_first);
    let second_id = sources.add_file("second.slime", old_second);
    let third_id = sources.add_file("third.slime", old_second);
    let parsed = slime_syntax::parse_with_edition(def_id, new_def, edition);
    let ItemKind::Fn(function) = &parsed.module.items[0].kind else {
        panic!("missing fixture function")
    };
    let mut sites = Vec::new();
    for (id, text) in [(first_id, old_first), (second_id, old_second), (third_id, old_second)] {
        for (start, _) in text.match_indices("f()") {
            sites.push((Span::from_usize(id, start, start + 3), "f".into()));
        }
    }
    let extended = blake3::hash(new_def.as_bytes());
    let original = Snapshot::from([
        (def_path.clone(), Some(blake3::hash(old_def.as_bytes()))),
        (first_path.clone(), Some(blake3::hash(old_first.as_bytes()))),
        (second_path.clone(), Some(blake3::hash(old_second.as_bytes()))),
        (third_path.clone(), Some(blake3::hash(old_second.as_bytes()))),
    ]);
    let mut overlay = Overlay::new(
        Required { sites, suffix: function.params.clone() },
        def_path.clone(),
        extended,
        original,
        def_id,
        old_def.into(),
    );
    let mut inputs = Inputs::default();
    for (p, id) in [(&def_path, def_id), (&first_path, first_id), (&second_path, second_id), (&third_path, third_id)] {
        inputs.patchable.insert(p.clone(), (id, edition));
    }
    inputs.files = Snapshot::from([
        (def_path.clone(), Some(extended)),
        (first_path.clone(), Some(blake3::hash(old_first.as_bytes()))),
        (second_path.clone(), Some(blake3::hash(old_second.as_bytes()))),
        (third_path.clone(), Some(blake3::hash(old_second.as_bytes()))),
    ]);
    fs::write(&first_path, new_first).expect("apply first caller");
    fs::write(&second_path, old_second).expect("leave second old");
    fs::write(&third_path, old_second).expect("leave third old");
    let first_only = inputs.snapshot();
    overlay
        .repair_batch_since(&mut inputs, &mut sources, first_only, None, Instant::now())
        .expect("apply first caller");
    let mut watcher = Notifications::new(&inputs);
    fs::write(&first_path, old_first).expect("reverse first caller");
    fs::write(&third_path, new_second).expect("advance third caller");
    fs::write(&second_path, "fn ").expect("truncate second caller");
    let mixed = inputs.snapshot();
    let started = Instant::now() - Duration::from_millis(200);
    std::thread::scope(|scope| {
        let path = second_path.clone();
        scope.spawn(move || {
            pause(Duration::from_millis(90));
            fs::write(path, new_second).expect("finish second caller");
        });
        assert!(overlay
            .repair_batch_since(&mut inputs, &mut sources, mixed, Some(&mut watcher), started)
            .is_none());
    });
    // Negative 3: second truncation after renewal still expires when no new caller completes.
    let mut sources = SourceMap::new();
    let (mut overlay, mut inputs, _, _) = make_overlay(&mut sources);
    fs::write(&first_path, new_first).expect("complete first caller");
    fs::write(&second_path, "fn ").expect("truncate second caller");
    let mut watcher = Notifications::new(&inputs);
    let mixed = inputs.snapshot();
    let started = Instant::now() - Duration::from_millis(200);
    assert!(overlay
        .repair_batch_since(&mut inputs, &mut sources, mixed, Some(&mut watcher), started)
        .is_none());
    fs::remove_dir_all(root).expect("clean fixture");
}
