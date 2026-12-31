//! Ordered, projection-scoped comparison of two independently compiled VM sessions.
use crate::commands::{module_stem, parse_typed_arg, read_source, resolve_package_dir};
use slime_lower::BuildProfile;
use slime_lsp::json::JsonValue as Json;
use slime_mir::{Module, Type};
use slime_pkg::{compile_package_with_sources, CompilePkgOptions, TargetKind};
use slime_vm::{NullCapabilities, Value, Vm};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};

#[derive(Debug, Clone)]
pub(crate) struct DiffArgs {
    base: String,
    candidate: String,
    case: String,
    prefix: Option<String>,
    reduce: Option<String>,
    keep: Option<String>,
    json: bool,
}

impl DiffArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let [base, candidate, flags @ ..] = args else {
            return Err(
                "usage: slime diff BASE CANDIDATE --case FILE [--prefix FILE | --reduce FILE | --keep-baseline FILE] [--json]".into(),
            );
        };
        if base.starts_with('-') || candidate.starts_with('-') {
            return Err("expected baseline and candidate paths before flags".into());
        }
        let (mut case, mut prefix, mut json) = (None, None, false);
        let mut reduce = None;
        let mut keep = None;
        let mut flags = flags.iter();
        while let Some(flag) = flags.next() {
            let mut path = || {
                flags
                    .next()
                    .filter(|s| !s.starts_with('-'))
                    .cloned()
                    .ok_or_else(|| format!("missing path for {flag}"))
            };
            match flag.as_str() {
                "--keep-baseline" if keep.is_none() => keep = Some(path()?),
                "--case" if case.is_none() => case = Some(path()?),
                "--reduce" if reduce.is_none() && prefix.is_none() => reduce = Some(path()?),
                "--prefix" if prefix.is_none() && reduce.is_none() => prefix = Some(path()?),
                "--json" if !json => json = true,
                _ => return Err(format!("unknown or duplicate diff option {flag}")),
            }
        }
        if keep.is_some() && (reduce.is_some() || prefix.is_some()) {
            return Err("use --keep-baseline on the case to preserve, separately from --reduce and --prefix".into());
        }
        Ok(Self {
            keep,
            base: base.clone(),
            candidate: candidate.clone(),
            case: case.ok_or("missing --case FILE")?,
            prefix,
            reduce,
            json,
        })
    }
}

#[derive(Clone)]
struct Step<'a> {
    id: &'a str,
    function: &'a str,
    args: &'a [&'a str],
}

#[derive(Clone)]
struct Case<'a> {
    target: TargetKind,
    name: &'a str,
    init: Option<&'a str>,
    watch: &'a [&'a str],
    steps: Vec<Step<'a>>,
    accepted: BTreeMap<(&'a str, &'a str), (&'a str, &'a str)>,
    budgets: BTreeMap<&'a str, u64>,
}

fn is_resource_path(path: &str) -> bool {
    matches!(
        path,
        "resource.steps"
            | "resource.alloc_count"
            | "resource.live_cells"
            | "resource.reserved_bytes"
            | "resource.peak_live_cells"
            | "resource.peak_live_tables"
            | "resource.peak_live_objects"
            | "resource.peak_reserved_bytes"
            | "resource.live_tables"
            | "resource.live_chans"
            | "resource.live_locks"
    )
}

fn is_peak_resource_path(path: &str) -> bool {
    matches!(
        path,
        "resource.peak_live_cells"
            | "resource.peak_live_tables"
            | "resource.peak_live_objects"
            | "resource.peak_reserved_bytes"
    )
}

impl<'a> Case<'a> {
    fn parse(rows: &'a [Vec<&'a str>]) -> Result<Self, String> {
        let identifier = |s: &str| {
            !s.is_empty()
                && s.len() <= 96
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        };
        let Some(["case", "v1", name]) = rows.first().map(Vec::as_slice) else {
            return Err("expected 'case v1 NAME'".into());
        };
        if !identifier(name) {
            return Err("invalid case name".into());
        }
        // Select dependencies and pointer width before resolving either side.
        // Older cases without the directive keep native semantics.
        let (target, directives) = match rows.get(1).map(Vec::as_slice) {
            Some(["target", "web"]) => (TargetKind::Web, &rows[2..]),
            Some(["target", "native"]) => (TargetKind::Native, &rows[2..]),
            _ => (TargetKind::Native, &rows[1..]),
        };
        let mut case = Self {
            target,
            name,
            init: None,
            watch: &[],
            steps: vec![],
            accepted: BTreeMap::new(),
            budgets: BTreeMap::new(),
        };
        for line in directives {
            match line.as_slice() {
                ["init", function]
                    if case.init.is_none() && case.steps.is_empty() && identifier(function) =>
                {
                    case.init = Some(function)
                }
                ["watch", paths @ ..]
                    if case.watch.is_empty()
                        && !paths.is_empty()
                        && paths.len() <= 16
                        && case.steps.is_empty() =>
                {
                    for (i, path) in paths.iter().enumerate() {
                        let mut fields = path.split('.');
                        let valid_root = *path == "stdout"
                            || is_resource_path(path)
                            || (matches!(fields.next(), Some("state" | "result"))
                                && fields.all(identifier));
                        if !valid_root || paths[..i].contains(path) || path.len() > 160 {
                            return Err(format!("invalid or duplicate projection {path}"));
                        }
                    }
                    case.watch = paths;
                }
                ["budget", path, "<=", raw_limit]
                    if is_resource_path(path) && case.watch.contains(path) =>
                {
                    let limit = raw_limit
                        .parse::<u64>()
                        .map_err(|_| format!("invalid resource budget limit {raw_limit}"))?;
                    if case.budgets.insert(path, limit).is_some() {
                        return Err(format!("duplicate budget for {path}"));
                    }
                }
                ["step", id, function, args @ ..]
                    if identifier(id)
                        && identifier(function)
                        && args.len() <= 16
                        && case.steps.len() < 256
                        && !case.watch.is_empty()
                        && case.accepted.is_empty() =>
                {
                    if case.steps.iter().any(|s| s.id == *id) {
                        return Err(format!("duplicate step {id}"));
                    }
                    case.steps.push(Step { id, function, args });
                }
                ["accept", id, path, before, after]
                    if before != after
                        && case.watch.contains(path)
                        && case.steps.iter().any(|s| s.id == *id) =>
                {
                    if case.accepted.insert((id, path), (before, after)).is_some() {
                        return Err(format!("duplicate expectation {id} {path}"));
                    }
                }
                _ => return Err(format!("invalid diff directive: {}", line.join(" "))),
            }
        }
        if case.steps.is_empty() {
            return Err("a diff case must observe at least one step".into());
        }
        Ok(case)
    }

    fn prefix(&self, count: usize) -> String {
        let mut text = format!("case v1 {}\n", self.name);
        if self.target == TargetKind::Web {
            text.push_str("target web\n");
        }
        if let Some(init) = self.init {
            text.push_str(&format!("init {init}\n"));
        }
        text.push_str(&format!("watch {}\n", self.watch.join(" ")));
        for step in &self.steps[..count] {
            text.push_str(&format!("step {} {}", step.id, step.function));
            for arg in step.args {
                text.push(' ');
                text.push_str(arg);
            }
            text.push('\n');
        }
        for (&(id, path), &(before, after)) in &self.accepted {
            if self.steps[..count].iter().any(|s| s.id == id) {
                text.push_str(&format!("accept {id} {path} {before} {after}\n"));
            }
        }
        for (&path, &limit) in &self.budgets {
            text.push_str(&format!("budget {path} <= {limit}\n"));
        }
        text
    }
}

mod consumers;
mod impact;
mod shaders;
mod regression;
use crate::program_inputs::Source;

fn load(path: &str, target: TargetKind, context: &mut consumers::Context) -> Result<(Module, String, Source), String> {
    if let Some(dir) = resolve_package_dir(path) {
        let pkg = compile_package_with_sources(
            &dir,
            &CompilePkgOptions {
                target,
                profile: BuildProfile::Dev,
                locked: false,
                offline: true,
                ..Default::default()
            },
            &mut context.files,
        )
        .map_err(|errors| {
            errors
                .into_iter()
                .map(|d| d.message)
                .collect::<Vec<_>>()
                .join("\n")
        })?;
        context.bind(&pkg);
        context.gpu = pkg.gpu;
        let hash = blake3::hash(&crate::program_inputs::identity(
            &pkg.mir,
            pkg.lockfile.to_toml().as_bytes(),
        ));
        Ok((pkg.mir, hash.to_string(), Source::Package(pkg.graph)))
    } else {
        let text = read_source(path)?;
        let edition = slime_pkg::Manifest::source_edition(std::path::Path::new(path))?;
        let render = |errors: Vec<slime_diagnostics::Diagnostic>| {
            crate::commands::render_diags(path, &text, &errors, false)
        };
        let (hir, check) = slime_lower::compile_source_for_target_with_edition(
            &text, target.pointer_width(), edition,
        ).map_err(render)?;
        let name = module_stem(path);
        let mut mir = slime_lower::lower_to_mir_with_profile(&name, &hir, &check, BuildProfile::Dev)
            .map_err(render)?;
        slime_lower::verify_mir(&mut mir).map_err(render)?;
        if hir.fns.values().any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu) {
            slime_lower::check_gpu_mir_for_target(
                &mir,
                slime_mir::GpuTargetProfile::portable_emulated_64(),
            )
            .map_err(render)?;
            context.gpu = Some(slime_lower::lower_to_gpu(&name, &hir, &check).map_err(render)?);
        }
        context.files.add_file("input.slime", text.clone());
        let hash = blake3::hash(&crate::program_inputs::identity(&mir, text.as_bytes()));
        Ok((mir, hash.to_string(), Source::File(path.to_owned(), text, target)))
    }
}

fn scalar(value: &Value) -> Result<String, String> {
    Ok(match value {
        Value::Bool(v) => format!("bool:{v}"),
        Value::U32(v) => format!("u32:{v}"),
        Value::I32(v) => format!("i32:{v}"),
        Value::U64(v) => format!("u64:{v}"),
        Value::I64(v) => format!("i64:{v}"),
        Value::F32(v) if v.is_finite() => format!("f32:{v:?}"),
        Value::F64(v) if v.is_finite() => format!("f64:{v:?}"),
        _ => return Err("expected a finite scalar observation".into()),
    })
}

fn project(
    mir: &Module,
    state: Option<&Value>,
    result: &Value,
    path: &str,
) -> Result<String, String> {
    let mut fields = path.split('.');
    let mut current = if fields.next() == Some("state") {
        state.ok_or("a state observation needs an initializer")?
    } else {
        result
    };
    for field in fields {
        current = match current {
            Value::Struct { id, fields } => mir
                .structs
                .get(id.index())
                .and_then(|def| def.fields.iter().position(|f| f.name == field))
                .and_then(|i| fields.get(i)),
            Value::Array(items) | Value::Tuple(items) => {
                field.parse::<usize>().ok().and_then(|i| items.get(i))
            }
            _ => None,
        }
        .ok_or_else(|| format!("cannot resolve {path} at {field}"))?;
    }
    scalar(current).map_err(|e| format!("{path}: {e}"))
}

struct Session<'m> {
    module: &'m Module,
    vm: Vm<'m>,
    state: Option<(Type, Value)>,
}

impl<'m> Session<'m> {
    fn new(module: &'m Module, init: Option<&str>) -> Result<Self, String> {
        if module.contains_secrets
            || !module.extern_fns.is_empty()
            || module.functions.iter().any(|f| f.is_fast_math)
        {
            return Err(
                "cannot compare a module with secrets, foreign functions or fast math".into(),
            );
        }
        let mut vm = Vm::new(module);
        let state = if let Some(name) = init {
            let f = module
                .func_by_name(name)
                .ok_or_else(|| format!("missing initializer {name}"))?;
            if f.param_count != 0
                || !f.needs.is_empty()
                || !matches!(
                    f.ret_ty,
                    Type::Struct(_)
                        | Type::I32
                        | Type::U32
                        | Type::I64
                        | Type::U64
                        | Type::Bool
                        | Type::F32
                        | Type::F64
                )
            {
                return Err(format!(
                    "initializer {name} must be a pure nullary state constructor"
                ));
            }
            let value = vm
                .call_by_name(name, vec![])
                .map_err(|e| format!("initializer {name}: {e}"))?;
            if !vm.take_stdout().is_empty() {
                return Err("initializer wrote output outside an observed step".into());
            }
            Some((f.ret_ty.clone(), value))
        } else {
            None
        };
        Ok(Self { module, vm, state })
    }

    fn observe(&mut self, step: &Step<'_>, paths: &[&str]) -> Result<Vec<String>, String> {
        let f = self
            .module
            .func_by_name(step.function)
            .ok_or_else(|| format!("missing function {}", step.function))?;
        // `Console` is captured deterministically by `self.vm.take_stdout()` below.
        if f.needs.caps.iter().any(|c| c != "Console") {
            return Err(format!("unrecorded provider {:?}", f.needs.caps));
        }
        let offset = usize::from(self.state.is_some());
        if f.param_count != step.args.len() + offset {
            return Err(format!("argument count changed for {}", step.function));
        }
        if let Some((ty, _)) = &self.state {
            let same_state = matches!(
                &f.locals[0].ty,
                Type::Ref { mutable: true, inner } if inner.as_ref() == ty
            );
            if !same_state {
                return Err(format!(
                    "{} needs the initialized state as first mut argument",
                    step.function
                ));
            }
        }
        let mut args = Vec::new();
        for (spec, local) in step.args.iter().zip(&f.locals[offset..]) {
            let (hint, raw) = spec
                .split_once(':')
                .ok_or("expected typed scalar argument T:V")?;
            if raw.contains(':') {
                return Err("invalid scalar".into());
            }
            let value = parse_typed_arg(raw, &local.ty)?;
            if scalar(&value)?.split_once(':').map(|(ty, _)| ty) != Some(hint) {
                return Err(format!("incorrect type for {spec}"));
            }
            args.push(value);
        }
        let track_peak = paths.iter().any(|p| is_peak_resource_path(p));
        let track_res = paths.iter().any(|p| is_resource_path(p));
        if track_peak && self.state.is_some() {
            return Err(
                "intra-step peak resource observations require stateless steps (no init state)".into(),
            );
        }
        let steps_before = self.vm.steps;
        let res_before = track_res.then(|| self.vm.debug_heap_resources());
        let mut peak_live_cells = res_before
            .as_ref()
            .map_or(0u64, |r| (r.heap_cells.len() + r.temp_cells.len() + r.shared_cells.len()) as u64);
        let mut peak_live_tables = res_before.as_ref().map_or(0u64, |r| r.tables.len() as u64);
        let mut peak_live_objects = res_before.as_ref().map_or(0u64, |r| {
            (r.heap_cells.len()
                + r.temp_cells.len()
                + r.shared_cells.len()
                + r.tables.len()
                + r.chans.len()
                + r.locks.len()) as u64
        });
        let mut peak_reserved_bytes = res_before.as_ref().map_or(0u64, |r| r.reserved_bytes);
        let result = if let Some((ty, previous)) = self.state.take() {
            let (next, result) = self
                .vm
                .call_with_mut_first(f.id, previous, args, &mut NullCapabilities, None)
                .map_err(|e| e.to_string())?;
            self.state = Some((ty, next));
            result
        } else if track_peak {
            let mut cursor = self
                .vm
                .debug_begin(f.id, args)
                .map_err(|e| e.to_string())?;
            let mut no_tracer = None;
            loop {
                let outcome = self
                    .vm
                    .debug_step_one(&mut cursor, &mut NullCapabilities, &mut no_tracer)
                    .map_err(|e| e.to_string())?;
                let snap = self.vm.debug_heap_resources();
                let cells = (snap.heap_cells.len() + snap.temp_cells.len() + snap.shared_cells.len()) as u64;
                let tables = snap.tables.len() as u64;
                let objects = cells + tables + snap.chans.len() as u64 + snap.locks.len() as u64;
                peak_live_cells = peak_live_cells.max(cells);
                peak_live_tables = peak_live_tables.max(tables);
                peak_live_objects = peak_live_objects.max(objects);
                peak_reserved_bytes = peak_reserved_bytes.max(snap.reserved_bytes);
                match outcome {
                    slime_vm::debugger::DebugStepOutcome::Returned(val) => break val,
                    slime_vm::debugger::DebugStepOutcome::Trapped { code, message, .. } => {
                        return Err(format!("{code:?}: {message}"));
                    }
                    slime_vm::debugger::DebugStepOutcome::Paused { .. } => {}
                }
            }
        } else {
            self.vm
                .call_by_name(step.function, args)
                .map_err(|e| e.to_string())?
        };
        let steps_delta = self.vm.steps.saturating_sub(steps_before);
        let res_after = track_res.then(|| self.vm.debug_heap_resources());
        // Drain output even if unobserved, so each step sees only its own writes.
        let stdout = self.vm.take_stdout();
        let state = self.state.as_ref().map(|(_, v)| v);
        paths
            .iter()
            .map(|p| {
                if *p == "stdout" {
                    if stdout.len() > 512 {
                        return Err("stdout observation exceeds 512 bytes".into());
                    }
                    let mut encoded = String::from("hex:");
                    for byte in stdout.as_bytes() {
                        use std::fmt::Write as _;
                        let _ = write!(encoded, "{byte:02x}");
                    }
                    Ok(encoded)
                } else if is_resource_path(p) {
                    let after = res_after.as_ref().ok_or("missing resource snapshot")?;
                    let before = res_before.as_ref().ok_or("missing baseline resource snapshot")?;
                    let val = match *p {
                        "resource.steps" => steps_delta,
                        "resource.alloc_count" => after.alloc_count.saturating_sub(before.alloc_count),
                        "resource.live_cells" => {
                            (after.heap_cells.len() + after.temp_cells.len() + after.shared_cells.len()) as u64
                        }
                        "resource.reserved_bytes" => after.reserved_bytes,
                        "resource.peak_live_cells" => peak_live_cells,
                        "resource.peak_live_tables" => peak_live_tables,
                        "resource.peak_live_objects" => peak_live_objects,
                        "resource.peak_reserved_bytes" => peak_reserved_bytes,
                        "resource.live_tables" => after.tables.len() as u64,
                        "resource.live_chans" => after.chans.len() as u64,
                        "resource.live_locks" => after.locks.len() as u64,
                        _ => unreachable!("guarded by is_resource_path"),
                    };
                    Ok(format!("u64:{val}"))
                } else {
                    project(self.module, state, &result, p)
                }
            })
            .collect()
    }
}

fn text(value: &str) -> Json {
    Json::String(value.to_owned())
}
fn object<const N: usize>(pairs: [(&str, Json); N]) -> Json {
    Json::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

#[derive(Default)]
struct Report {
    completed: usize,
    differences: usize,
    first: Option<Json>,
    review: Option<Json>,
    review_values: Option<(Vec<String>, Vec<String>)>,
    prefix: Option<usize>,
    last_equal: bool,
    missing: Option<String>,
}

impl Report {
    fn compare(
        &mut self,
        case: &Case<'_>,
        base: &Module,
        candidate: &Module,
    ) -> Result<(), String> {
        let mut a = Session::new(base, case.init).map_err(|e| format!("baseline init: {e}"))?;
        let mut b =
            Session::new(candidate, case.init).map_err(|e| format!("candidate init: {e}"))?;
        for (index, step) in case.steps.iter().enumerate() {
            let before = a
                .observe(step, case.watch)
                .map_err(|e| format!("baseline {}: {e}", step.id))?;
            let after = b
                .observe(step, case.watch)
                .map_err(|e| format!("candidate {}: {e}", step.id))?;
            self.completed += 1;
            self.last_equal = before == after;
            for ((path, x), y) in case.watch.iter().zip(&before).zip(&after) {
                if let Some(&limit) = case.budgets.get(path) {
                    if let Some(actual) = y.strip_prefix("u64:").and_then(|s| s.parse::<u64>().ok()) {
                        if actual > limit {
                            let violation = object([
                                ("index", Json::Number(index as f64)),
                                ("step", text(step.id)),
                                ("function", text(step.function)),
                                ("projection", text(path)),
                                ("before", text(&format!("u64:<={limit}"))),
                                ("after", text(y)),
                                ("accepted", Json::Bool(false)),
                                ("expected", text(&format!("u64:<={limit}"))),
                            ]);
                            self.differences += 1;
                            if self.first.is_none() {
                                self.first = Some(violation.clone());
                                self.prefix.get_or_insert(index + 1);
                            }
                            if self.review.is_none() {
                                self.review_values = Some((before.clone(), after.clone()));
                                self.review = Some(violation);
                                self.prefix = Some(index + 1);
                            }
                            continue;
                        }
                    }
                }
                let expected = case.accepted.get(&(step.id, path));
                if x == y && expected.is_none() {
                    continue;
                }
                let approved = expected == Some(&(x.as_str(), y.as_str()));
                let observation = object([
                    ("index", Json::Number(index as f64)),
                    ("step", text(step.id)),
                    ("function", text(step.function)),
                    ("projection", text(path)),
                    ("before", text(x)),
                    ("after", text(y)),
                    ("accepted", Json::Bool(approved)),
                    (
                        "expected",
                        expected
                            .map(|(old, new)| Json::Array(vec![text(old), text(new)]))
                            .unwrap_or(Json::Null),
                    ),
                ]);
                if x != y {
                    self.differences += 1;
                    if self.first.is_none() {
                        self.first = Some(observation.clone());
                        self.prefix.get_or_insert(index + 1);
                    }
                }
                if !approved && self.review.is_none() {
                    self.review_values = Some((before.clone(), after.clone()));
                    self.review = Some(observation);
                    self.prefix = Some(index + 1);
                }
            }
        }
        Ok(())
    }

    // Keep the final request and every scoped approval in the prefix.
    // A trial must reproduce the entire watched state on BOTH sides of
    // the review step. Preserving only the exit code can change the bug.
    fn reduce(
        &self,
        case: &Case<'_>,
        base: &Module,
        candidate: &Module,
        path: &str,
    ) -> Result<Json, String> {
        let Some(count) = self.prefix.filter(|_| self.verdict().1 == 1) else {
            return Ok(Json::Null);
        };
        let mut best = case.clone();
        best.steps.truncate(count);
        let mut width = count - 1;
        let mut attempts = 0;
        let mut complete = true;
        'search: while width > 0 {
            let mut start = 0;
            while start + width < best.steps.len() {
                if best.steps[start..start + width]
                    .iter()
                    .any(|step| case.accepted.keys().any(|(id, _)| *id == step.id))
                {
                    start += width;
                    continue;
                }
                if attempts == 128 {
                    complete = false;
                    break 'search;
                }
                attempts += 1;
                let mut trial = best.clone();
                trial.steps.drain(start..start + width);
                let mut observed = Report::default();
                if observed.compare(&trial, base, candidate).is_ok()
                    && observed.prefix == Some(trial.steps.len())
                    && observed.review_values == self.review_values
                {
                    best = trial;
                    if width == 1 {
                        start = 0;
                    }
                } else {
                    start += width;
                }
            }
            width /= 2;
        }
        let size = best.steps.len();
        File::create_new(path)
            .and_then(|mut f| f.write_all(best.prefix(size).as_bytes()))
            .map_err(|e| format!("cannot create reduced case {path}: {e}"))?;
        Ok(object([
            ("path", text(path)),
            ("prefix_steps", Json::Number(count as f64)),
            ("retained_steps", Json::Number(size as f64)),
            ("attempts", Json::Number(attempts as f64)),
            ("search_complete", Json::Bool(complete)),
        ]))
    }

    fn verdict(&self) -> (&'static str, i32) {
        if self.missing.is_some() {
            ("missing_coverage", 4)
        } else if self.review.is_some() {
            ("needs_review", 1)
        } else if self.first.is_some() {
            ("intended_change", 0)
        } else {
            ("equivalent_observations", 0)
        }
    }
}

impl DiffArgs {
    pub(crate) fn run(&self) -> Result<i32, String> {
        let (code, output) = self.render()?;
        println!("{output}");
        Ok(code)
    }

    pub(crate) fn render(&self) -> Result<(i32, String), String> {
        let mut source = String::new();
        File::open(&self.case)
            .and_then(|file| file.take(65_537).read_to_string(&mut source))
            .map_err(|e| format!("{}: {e}", self.case))?;
        if source.len() > 65_536 {
            return Err("diff case exceeds 64 KiB".into());
        }
        let rows = source
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| l.split_whitespace().collect())
            .collect::<Vec<_>>();
        let case = Case::parse(&rows)?;
        let mut original_files = consumers::Context::default();
        let mut proposed_files = consumers::Context::default();
        let (base, base_hash, original) = load(&self.base, case.target, &mut original_files)?;
        let (candidate, candidate_hash, proposed) = load(&self.candidate, case.target, &mut proposed_files)?;
        let mut report = Report::default();
        report.missing = report.compare(&case, &base, &candidate).err();
        let (verdict, code) = report.verdict();
        let mut kept = Json::Null;
        if let Some(path) = &self.keep {
            if code != 1 || !case.accepted.is_empty() {
                return Err("keeping the baseline requires a complete unapproved difference without accept directives".into());
            }
            let test = regression::render(&case, &base)?;
            original.verify(&base, &test, true)?;
            proposed.verify(&candidate, &test, false)?;
            File::create_new(path)
                .and_then(|mut f| f.write_all(test.as_bytes()))
                .map_err(|e| format!("cannot create test {path}: {e}"))?;
            kept = text(path);
        }
        let mut prefix = Json::Null;
        if let (Some(path), Some(count)) = (&self.prefix, report.prefix) {
            File::create_new(path)
                .and_then(|mut f| f.write_all(case.prefix(count).as_bytes()))
                .map_err(|e| format!("cannot create prefix {path}: {e}"))?;
            prefix = text(path);
        }
        let reduction = match &self.reduce {
            Some(path) => report.reduce(&case, &base, &candidate, path)?,
            None => Json::Null,
        };
        let inputs = case
            .steps
            .iter()
            .enumerate()
            .map(|(index, s)| {
                object([
                    ("step", text(s.id)),
                    ("compared", Json::Bool(index < report.completed)),
                    ("function", text(s.function)),
                    (
                        "args",
                        Json::Array(s.args.iter().map(|a| text(a)).collect()),
                    ),
                ])
            })
            .collect();
        let repro = [
            "slime",
            "diff",
            &self.base,
            &self.candidate,
            "--case",
            &self.case,
            "--json",
        ];
        let result = object([
            ("schema_version", Json::Number(1.0)),
            ("case", text(case.name)),
            ("verdict", text(verdict)),
            ("backend", text("vm")),
            ("target", text(case.target.as_str())),
            (
                "impact",
                impact::report(&base, &candidate, &original_files, &proposed_files, &case),
            ),
            ("baseline_blake3", text(&base_hash)),
            ("candidate_blake3", text(&candidate_hash)),
            (
                "case_blake3",
                text(&blake3::hash(source.as_bytes()).to_string()),
            ),
            ("init", case.init.map(text).unwrap_or(Json::Null)),
            ("inputs", Json::Array(inputs)),
            (
                "watch",
                Json::Array(case.watch.iter().map(|p| text(p)).collect()),
            ),
            ("steps_compared", Json::Number(report.completed as f64)),
            ("differences", Json::Number(report.differences as f64)),
            (
                "first_difference",
                report.first.clone().unwrap_or(Json::Null),
            ),
            ("first_review", report.review.clone().unwrap_or(Json::Null)),
            (
                "last_compared_step_equal",
                if report.completed == 0 {
                    Json::Null
                } else {
                    Json::Bool(report.last_equal)
                },
            ),
            (
                "missing",
                report.missing.as_deref().map(text).unwrap_or(Json::Null),
            ),
            ("prefix", prefix),
            ("verified_test", kept),
            ("reduction", reduction.clone()),
            ("repro", Json::Array(repro.into_iter().map(text).collect())),
        ]);
        if self.json {
            return Ok((code, result.to_json_string()));
        }
        let mut lines = vec![format!(
            "{}  {verdict}  {}/{} steps  {} differences",
            case.name,
            report.completed,
            case.steps.len(),
            report.differences
        )];
        if case.target == TargetKind::Web {
            lines.push("web target graph evaluated in the VM".into());
        }
        for (label, observation) in [("first", &report.first), ("review", &report.review)] {
            if let Some(o) = observation {
                if label == "review" && report.first.as_ref() == Some(o) {
                    continue;
                }
                let field = |key| o.get(key).and_then(Json::as_str).unwrap_or("?");
                lines.push(format!(
                    "{label}  {} / {}  {} → {}",
                    field("step"),
                    field("projection"),
                    field("before"),
                    field("after")
                ));
            }
        }
        if let Some(assets) = result
            .get("impact")
            .and_then(|i| i.get("inputs_after"))
            .and_then(|i| i.get("embedded"))
            .and_then(Json::as_array)
        {
            let changed = assets.iter()
                .filter(|row| row.get("comparison").and_then(Json::as_str) == Some("changed"))
                .count();
            if changed > 0 {
                lines.push(format!("Changed embedded inputs  {changed}"));
            }
        }
        if let Some(roots) = result
            .get("impact")
            .and_then(|i| i.get("allocations"))
            .and_then(Json::as_array)
        {
            lines.extend(roots.iter().filter_map(impact::allocation_change));
        }
        if let Some(side) = result.get("impact").and_then(|impact| impact.get("abi_consumers")).and_then(|abi| abi.get("after")) {
            if let Some(calls) = side.get("direct_calls").and_then(Json::as_array) {
                let users = side.get("changed_layout_users").and_then(Json::as_array).map_or(0, <[_]>::len);
                lines.push(format!(
                    "Candidate package graph  {} cross-package call sites  {users} changed record uses  external consumers unknown",
                    calls.len()
                ));
            }
        }
        if let Some(path) = &self.keep {
            lines.push(format!("Verified baseline test saved to {path}"));
        }
        if let Some(path) = reduction.get("path").and_then(Json::as_str) {
            lines.push(format!("Reduced case saved to {path}"));
        }
        if let Some(reason) = report.missing {
            lines.push(reason);
        }
        lines.push(format!(
            "repro argv {}",
            result
                .get("repro")
                .map(Json::to_json_string)
                .unwrap_or_default()
        ));
        Ok((code, lines.join("\n")))
    }
}
