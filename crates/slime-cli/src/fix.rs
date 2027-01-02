//! Safe, verified machine-applicable autofixes (`slime fix`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use slime_db::SlimeDb;
use slime_diagnostics::{
    apply_non_overlapping_edits, synthesize_edition_05_brace_edits, synthesize_suggestions,
    Applicability, Diagnostic, FixContext, Severity, SourceMap, Span, Suggestion,
};
use slime_lower::BuildProfile;
use slime_syntax::Edition;

use crate::commands::{json_escape, read_source};

const MAX_FIX_ROUNDS: usize = 5;

/// Parsed CLI options for `slime fix`.
#[derive(Clone, Debug)]
pub(crate) struct FixArgs {
    pub path: String,
    pub plan: bool,
    pub edition: Option<Edition>,
    pub expect_sha256: Option<String>,
    pub json: bool,
}

/// Summary of fixing a single source file.
#[derive(Clone, Debug)]
pub(crate) struct FixFileReport {
    pub file: String,
    pub original: String,
    pub rewritten: String,
    pub errors_before: usize,
    pub errors_after: usize,
    #[cfg(test)]
    pub had_suggestions: bool,
    pub applied: Vec<Suggestion>,
    pub hints: Vec<Suggestion>,
    pub skipped: usize,
    pub edition_edits: usize,
}

impl FixArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let mut path = None;
        let mut plan = false;
        let mut edition = None;
        let mut expect_sha256 = None;
        let mut json = false;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--plan" => plan = true,
                "--json" => json = true,
                "--edition" => {
                    i += 1;
                    let raw = args.get(i).ok_or_else(|| {
                        "missing value after `--edition` (expected `0.4` or `0.5`)".to_owned()
                    })?;
                    edition = Some(Edition::parse(raw)?);
                }
                "--expect-sha256" => {
                    i += 1;
                    let raw = args.get(i).ok_or_else(|| {
                        "missing value after `--expect-sha256`".to_owned()
                    })?;
                    if raw.len() != 64 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(format!("invalid `--expect-sha256` digest `{raw}` (expected 64 hex chars)"));
                    }
                    expect_sha256 = Some(raw.to_ascii_lowercase());
                }
                flag if flag.starts_with('-') => {
                    return Err(format!("unknown option `{flag}` for `slime fix`"));
                }
                pos => {
                    if path.is_some() {
                        return Err(format!("unexpected extra argument `{pos}` for `slime fix`"));
                    }
                    path = Some(pos.to_owned());
                }
            }
            i += 1;
        }
        let path = path.ok_or_else(|| {
            "usage: slime fix <file|pkg> [--plan] [--edition 0.4|0.5] [--expect-sha256 HEX] [--json]".to_owned()
        })?;
        Ok(Self {
            path,
            plan,
            edition,
            expect_sha256,
            json,
        })
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        let reports = fix_path_checked(
            &self.path,
            self.plan,
            self.edition,
            self.expect_sha256.as_deref(),
        )?;
        if self.json {
            println!("{}", render_json(&reports, self.plan, self.edition));
        } else {
            print!("{}", render_human(&reports, self.plan));
        }
        let remaining: usize = reports.iter().map(|r| r.errors_after).sum();
        Ok(if remaining == 0 { 0 } else { 1 })
    }
}

/// How `0.4` ordinary strings combining consecutive braces (`{{`/`}}`) with
/// backslash escapes are migrated to Edition `0.5`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DoubleBraceMode {
    /// Single-file migration without bumping `slime.toml`: refuse atomically so
    /// re-running cannot silently double-escape a still-`0.4` file.
    RawOrRefuse,
    /// Package migration that bumps `slime.toml`: double every raw non-escape
    /// brace (`{{` -> `{{{{`) so output matches `0.4` and reruns stay idempotent.
    RawOrDouble,
}

/// Fixes a file or package while rejecting stale source text before writing.
pub(crate) fn fix_path_checked(
    raw: &str,
    plan: bool,
    edition: Option<Edition>,
    expect_sha256: Option<&str>,
) -> Result<Vec<FixFileReport>, String> {
    let (mut files, pkg_manifest) = collect_target_files_with_manifest(raw)?;
    if expect_sha256.is_some() && files.len() != 1 {
        return Err("`--expect-sha256` requires a single target file".to_owned());
    }
    let bump_manifest = edition.zip(pkg_manifest);
    let double_brace_mode = if bump_manifest.is_some() {
        DoubleBraceMode::RawOrDouble
    } else {
        DoubleBraceMode::RawOrRefuse
    };
    let mut pkg_db: Option<(SlimeDb, std::collections::HashSet<PathBuf>, Option<PathBuf>)> = None;
    if let Some(pkg_dir) = crate::commands::resolve_package_dir(raw) {
        let mut db = SlimeDb::new();
        match db.load_package(&pkg_dir, slime_pkg::TargetKind::Native) {
            Ok(_) => {
                let pkg_canon = pkg_dir.canonicalize().ok();
                let entry_set = db
                    .workspace()
                    .map(|ws| {
                        ws.packages
                            .values()
                            .filter(|p| {
                                pkg_canon
                                    .as_ref()
                                    .zip(p.root.canonicalize().ok().as_ref())
                                    .map_or(p.root == pkg_dir, |(a, b)| a == b)
                            })
                            .map(|p| {
                                p.entry_file
                                    .canonicalize()
                                    .unwrap_or_else(|_| p.entry_file.clone())
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                pkg_db = Some((db, entry_set, pkg_canon));
            }
            Err(diags) => {
                let msg = diags
                    .iter()
                    .map(|d| d.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ");
                eprintln!(
                    "warning: failed to load package `{}` ({msg}); checking files standalone",
                    pkg_dir.display()
                );
            }
        }
    }

    // Phase 1: pre-read and validate every target file before modifying anything on disk.
    let mut targets: Vec<(PathBuf, String, String, Edition)> = Vec::with_capacity(files.len());
    for file in &files {
        let label = file.display().to_string();
        let source = read_source(&label)?;
        if let Some(expected) = expect_sha256 {
            let actual = slime_pkg::sha256_hex(source.as_bytes());
            if actual != expected {
                return Err(format!(
                    "stale text for `{label}`: expected sha256 {expected}, found {actual}; refusing to write"
                ));
            }
        }
        let source_edition = slime_pkg::Manifest::source_edition(file)?;
        if edition == Some(Edition::V04) && source_edition == Edition::V05 {
            if let Some(reason) = v05_to_v04_ambiguity_reason(&source) {
                return Err(format!(
                    "refusing ambiguous edition downgrade from `0.5` to `0.4` for `{label}`: {reason}"
                ));
            }
        }
        if edition == Some(Edition::V05) && source_edition != Edition::V05 {
            // Pre-validate (and refuse atomically in RawOrRefuse mode) before writing anything.
            let _ = plan_v04_double_brace_edits(&label, &source, double_brace_mode)?;
        }
        targets.push((file.clone(), label, source, source_edition));
    }
    let manifest_snapshot = if let Some((target_ed, ref mpath)) = bump_manifest {
        let mlabel = mpath.display().to_string();
        let mtext = read_source(&mlabel)?;
        let edit = plan_manifest_edition_edit(&mtext, target_ed)?;
        Some((mpath.clone(), mlabel, mtext, edit))
    } else {
        None
    };

    // Collect transitive cross-file `Console` requirements across package entry files
    // and submodules before per-file brace edits shift byte offsets.
    let mut console_spans_by_canon: BTreeMap<PathBuf, BTreeSet<(u32, u32)>> = BTreeMap::new();
    if edition == Some(Edition::V05) {
        if let Some((db, entry_set, Some(pkg_canon))) = pkg_db.as_mut() {
            for (file, _, source, _) in &targets {
                let file_canon = file.canonicalize().unwrap_or_else(|_| file.clone());
                if !entry_set.contains(&file_canon) {
                    continue;
                }
                let rep = db.update_overlay(file, source);
                if let Some(le) = db.linked_entry_with_mir(rep.file) {
                    if let Some(ws) = db.workspace() {
                        for (src_name, spans) in le.console_fns_by_file {
                            let Some((pkg_name, rel)) = src_name.split_once('/') else {
                                continue;
                            };
                            let Some(pkg) = ws.packages.get(pkg_name) else {
                                continue;
                            };
                            let path = pkg.root.join(rel);
                            let canon = path.canonicalize().unwrap_or(path);
                            if canon.starts_with(pkg_canon.as_path()) {
                                console_spans_by_canon.entry(canon).or_default().extend(spans);
                            }
                        }
                    }
                }
            }
        }
    }

    // Phase 2: plan all rewrites in memory.
    let empty_spans = BTreeSet::new();
    let mut reports = Vec::with_capacity(targets.len());
    for (file, label, source, source_edition) in targets {
        // An opted-in file already uses interpolation. Escaping its braces
        // would silently replace expressions with literal text, whereas the
        // `Console` effect rewriter is idempotent and always runs for `--edition 0.5`.
        let migrate_braces = edition == Some(Edition::V05) && source_edition != Edition::V05;
        let file_canon = file.canonicalize().unwrap_or_else(|_| file.clone());
        let extra_console = console_spans_by_canon.get(&file_canon).unwrap_or(&empty_spans);
        let report = match pkg_db.as_mut() {
            Some((db, entry_set, _)) if entry_set.contains(&file_canon) => {
                let rep = fix_with_checker(
                    &label,
                    &source,
                    source_edition,
                    edition,
                    migrate_braces,
                    migrate_braces.then_some(double_brace_mode),
                    extra_console,
                    true,
                    |src| {
                        let (sm, mut diags) = check_pkg_file(db, &file, &label, src);
                        if migrate_braces {
                            let fid = slime_diagnostics::FileId(0);
                            let parsed_v05 = slime_syntax::parse_with_edition(fid, src, Edition::V05);
                            if parsed_v05.diagnostics.has_errors() {
                                diags.extend(
                                    parsed_v05
                                        .diagnostics
                                        .as_slice()
                                        .iter()
                                        .filter(|d| d.severity == Severity::Error)
                                        .cloned(),
                                );
                            }
                        }
                        (sm, diags)
                    },
                );
                // Restore file overlay state matching disk when `--plan` leaves it unchanged.
                let db_src = if plan { &source } else { &rep.rewritten };
                let _ = db.update_overlay(&file, db_src);
                rep
            }
            Some((_, _, Some(pkg_canon)))
                if file_canon.starts_with(pkg_canon.as_path()) && edition.is_some() =>
            {
                // Package submodule: standalone type checking misses sibling declarations in
                // the package entry file. Verify edition migration edits at the parse level
                // and skip standalone Phase 2 autofixes that lack full package context.
                let target_ed = edition.unwrap_or(Edition::V05);
                fix_with_checker(
                    &label,
                    &source,
                    source_edition,
                    edition,
                    migrate_braces,
                    migrate_braces.then_some(double_brace_mode),
                    extra_console,
                    false,
                    |src| {
                        let mut sm = SourceMap::new();
                        let fid = sm.add_file(&label, src);
                        let parsed = slime_syntax::parse_with_edition(fid, src, target_ed);
                        (sm, parsed.diagnostics.into_vec())
                    },
                )
            }
            _ => fix_source_with_braces(
                &label,
                &source,
                edition,
                migrate_braces,
                migrate_braces.then_some(double_brace_mode),
            ),
        };
        reports.push(report);
    }

    // Append manifest edition bump report only when every source file ended clean.
    let all_clean = reports.iter().all(|r| r.errors_after == 0);
    let wants_manifest_bump = matches!(&manifest_snapshot, Some((_, _, _, Some(_))));
    if let Some((mpath, mlabel, mtext, Some((start, end, replacement)))) = manifest_snapshot {
        if all_clean {
            let mut rewritten = mtext.clone();
            rewritten.replace_range(start..end, &replacement);
            let msg = format!(
                "set package edition to `{}` in `slime.toml`",
                edition.unwrap_or(Edition::V05).as_str()
            );
            let sug = Suggestion::safe(
                msg,
                Span::new(slime_diagnostics::FileId(0), start as u32, end as u32),
                replacement,
            );
            files.push(mpath);
            reports.push(FixFileReport {
                file: mlabel,
                original: mtext,
                rewritten,
                errors_before: 0,
                errors_after: 0,
                #[cfg(test)]
                had_suggestions: true,
                applied: vec![sug],
                hints: Vec::new(),
                skipped: 0,
                edition_edits: 1,
            });
        }
    }

    // Phase 3: verify no file changed on disk during planning, then commit all writes.
    // Never write edition 0.5 brace migrations to package files when sibling errors
    // withhold the `slime.toml` bump, or a subsequent rerun will double-escape them.
    if !plan {
        if edition == Some(Edition::V05) && wants_manifest_bump && !all_clean {
            let remaining: usize = reports.iter().map(|r| r.errors_after).sum();
            return Err(format!(
                "refusing partial edition `0.5` migration: {remaining} error(s) remain so `slime.toml` was not bumped and no files were written"
            ));
        }
        for report in &reports {
            if report.rewritten != report.original {
                let current_disk = read_source(&report.file)?;
                if current_disk != report.original {
                    return Err(format!(
                        "stale text for `{}`: file changed on disk during fix planning; refusing to write",
                        report.file
                    ));
                }
            }
        }
        for (file, report) in files.iter().zip(&reports) {
            if report.rewritten != report.original {
                fs::write(file, &report.rewritten)
                    .map_err(|e| format!("failed to write `{}`: {e}", report.file))?;
            }
        }
    }
    Ok(reports)
}

fn check_pkg_file(
    db: &mut SlimeDb,
    path: &Path,
    label: &str,
    source: &str,
) -> (SourceMap, Vec<Diagnostic>) {
    let mut sources = SourceMap::new();
    let fid = sources.add_file(label, source);
    slime_hir::register_std_sources(&mut sources);
    let rep = db.update_overlay(path, source);
    let mut diags = db.diagnostics(rep.file);
    let mut used_linked = false;
    if diags.iter().any(Diagnostic::is_error) {
        if let Some(le) = db.linked_entry_with_mir(rep.file) {
            diags = le.diagnostics;
            used_linked = true;
        } else {
            diags.extend(db.cross_pkg_diagnostics_for_file(rep.file));
        }
    } else {
        diags.extend(db.cross_pkg_diagnostics_for_file(rep.file));
    }
    if !used_linked {
        if let Some(hir) = db.hir(rep.file) {
            let mut import_diags = Vec::new();
            slime_hir::check_unresolved_imports(hir, &mut import_diags);
            if !import_diags.is_empty() {
                synthesize_suggestions(&mut import_diags, &sources, &FixContext::default());
                diags.extend(import_diags);
            }
        }
        append_mir_diagnostics(db, rep.file, fid, label, &sources, &mut diags);
    }
    for d in &mut diags {
        let foreign_primary = used_linked
            && d.primary_span()
                .is_some_and(|sp| !sp.file.is_dummy() && sp.file != rep.file);
        if foreign_primary {
            d.suggestions.clear();
        } else {
            d.suggestions
                .retain(|s| s.span.file.is_dummy() || s.span.file == rep.file);
        }
        for l in &mut d.labels {
            if l.span.file.is_dummy() || l.span.file == rep.file {
                l.span.file = fid;
            }
        }
        for s in &mut d.suggestions {
            if s.span.file.is_dummy() || s.span.file == rep.file {
                s.span.file = fid;
            }
        }
    }
    (sources, diags)
}

fn append_mir_diagnostics(
    db: &SlimeDb,
    db_fid: slime_diagnostics::FileId,
    local_fid: slime_diagnostics::FileId,
    file_name: &str,
    sources: &SourceMap,
    diags: &mut Vec<Diagnostic>,
) {
    let has_frontend_errors = diags.iter().any(|d| d.severity == Severity::Error);
    if has_frontend_errors {
        return;
    }
    if let (Some(hir), Some(check)) = (db.hir(db_fid), db.check_result(db_fid)) {
        let mir_res =
            slime_lower::lower_to_mir_with_profile(file_name, hir, check, BuildProfile::Dev)
                .and_then(|mut mir| {
                    slime_lower::verify_mir(&mut mir)?;
                    Ok(mir)
                });
        if let Err(mut mir_diags) = mir_res {
            for d in &mut mir_diags {
                for label in &mut d.labels {
                    if label.span.file.is_dummy() || label.span.file == db_fid {
                        label.span.file = local_fid;
                    }
                }
                for s in &mut d.suggestions {
                    if s.span.file.is_dummy() || s.span.file == db_fid {
                        s.span.file = local_fid;
                    }
                }
            }
            let ctx = FixContext::default();
            synthesize_suggestions(&mut mir_diags, sources, &ctx);
            diags.extend(mir_diags);
        }
    }
}

/// Yields `(open_quote, close_quote_excl, raw_inner)` for every ordinary double-quoted
/// string literal, skipping comments, nested block comments, raw strings (`r"..."`,
/// `r#"..."#`), loop labels (`'ident`), and char literals (including `\u{...}` and `\xHH`).
fn for_each_ordinary_string_raw(source: &str, mut f: impl FnMut(usize, usize, &str)) {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b == b'r'
            && i.checked_sub(1)
                .and_then(|p| source[..=p].chars().next_back())
                .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
        {
            let mut j = i + 1;
            let mut hashes = 0usize;
            while bytes.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            if bytes.get(j) == Some(&b'"') {
                j += 1;
                while j < bytes.len() {
                    if bytes[j] == b'"'
                        && j + 1 + hashes <= bytes.len()
                        && bytes[j + 1..j + 1 + hashes].iter().all(|&h| h == b'#')
                    {
                        j += 1 + hashes;
                        break;
                    }
                    j += 1;
                }
                i = j;
                continue;
            }
        }
        if b == b'\'' {
            i += 1;
            if let Some(ch) = source[i..].chars().next() {
                if ch.is_ascii_alphabetic() || ch == '_' {
                    let mut end = i + ch.len_utf8();
                    for c in source[end..].chars() {
                        if c.is_ascii_alphanumeric() || c == '_' {
                            end += c.len_utf8();
                        } else {
                            break;
                        }
                    }
                    if bytes.get(end) != Some(&b'\'') {
                        i = end;
                        continue;
                    }
                }
            }
            if bytes.get(i) == Some(&b'\\') {
                i = skip_raw_escape(bytes, i);
            } else {
                while i < bytes.len() && bytes[i] != b'\'' && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            if bytes.get(i) == Some(&b'\'') {
                i += 1;
            }
            continue;
        }
        if b == b'"' {
            let open = i;
            i += 1;
            let start = i;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i = skip_raw_escape(bytes, i),
                    b'"' => {
                        f(open, i + 1, &source[start..i]);
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        i += 1;
    }
}

fn skip_raw_escape(bytes: &[u8], i: usize) -> usize {
    if bytes.get(i + 1) == Some(&b'u') && bytes.get(i + 2) == Some(&b'{') {
        let mut j = i + 3;
        while j < bytes.len() && bytes[j] != b'}' && bytes[j] != b'"' && bytes[j] != b'\'' && bytes[j] != b'\n' {
            j += 1;
        }
        if bytes.get(j) == Some(&b'}') {
            j += 1;
        }
        j
    } else if bytes.get(i + 1) == Some(&b'x') {
        let mut j = i + 2;
        let mut hex = 0usize;
        while hex < 2 && bytes.get(j).is_some_and(|c| c.is_ascii_hexdigit()) {
            j += 1;
            hex += 1;
        }
        j
    } else {
        (i + 2).min(bytes.len())
    }
}

fn v05_to_v04_ambiguity_reason(source: &str) -> Option<&'static str> {
    let mut saw_interp = false;
    let mut saw_escaped = false;
    for_each_ordinary_string_raw(source, |_, _, raw| {
        if saw_interp {
            return;
        }
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i = skip_raw_escape(bytes, i),
                b'{' if bytes.get(i + 1) == Some(&b'{') => {
                    saw_escaped = true;
                    i += 2;
                }
                b'}' if bytes.get(i + 1) == Some(&b'}') => {
                    saw_escaped = true;
                    i += 2;
                }
                b'{' | b'}' => {
                    saw_interp = true;
                    return;
                }
                _ => i += 1,
            }
        }
    });
    if saw_interp {
        return Some("string interpolation `{...}` would silently become literal text in edition 0.4");
    }
    saw_escaped.then_some("escaped braces `{{`/`}}` would silently double in literal output in edition 0.4")
}

/// Plans edition rewrites for `0.4` ordinary strings containing consecutive
/// unescaped braces (`{{`/`}}`/`{{{`/`}}}}`, etc.):
/// - Escape-free strings become raw strings (`r"..."`) preserving exact bytes.
/// - Strings combining consecutive braces with backslash escapes double every
///   non-escape `{`/`}` under [`DoubleBraceMode::RawOrDouble`], or refuse
///   atomically under [`DoubleBraceMode::RawOrRefuse`].
fn plan_v04_double_brace_edits(
    label: &str,
    source: &str,
    mode: DoubleBraceMode,
) -> Result<Vec<Suggestion>, String> {
    let mut edits = Vec::new();
    let mut refusal = None;
    for_each_ordinary_string_raw(source, |open, close, raw| {
        if refusal.is_some() {
            return;
        }
        let bytes = raw.as_bytes();
        let mut has_double_brace = false;
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i = skip_raw_escape(bytes, i),
                b'{' | b'}' => {
                    let ch = bytes[i];
                    let start = i;
                    while i < bytes.len() && bytes[i] == ch {
                        i += 1;
                    }
                    if i - start >= 2 {
                        has_double_brace = true;
                        break;
                    }
                }
                _ => i += 1,
            }
        }
        if !has_double_brace {
            return;
        }
        if raw.contains('\\') || raw.contains('"') {
            match mode {
                DoubleBraceMode::RawOrRefuse => {
                    refusal = Some(format!(
                        "refusing ambiguous edition upgrade from `0.4` to `0.5` for `{label}`: string at byte {open} combines literal `{{{{`/`}}}}` with backslash escapes and cannot be rewritten safely to a raw string without altering output (run `slime fix <pkg> --edition 0.5` or bump `slime.toml` to `edition = \"0.5\"` first)"
                    ));
                }
                DoubleBraceMode::RawOrDouble => {
                    let mut j = 0;
                    while j < bytes.len() {
                        match bytes[j] {
                            b'\\' => j = skip_raw_escape(bytes, j),
                            b'{' => {
                                let pos = (open + 1 + j) as u32;
                                edits.push(Suggestion::safe(
                                    "escape literal `{` for edition 0.5",
                                    Span::new(slime_diagnostics::FileId(0), pos, pos + 1),
                                    "{{",
                                ));
                                j += 1;
                            }
                            b'}' => {
                                let pos = (open + 1 + j) as u32;
                                edits.push(Suggestion::safe(
                                    "escape literal `}` for edition 0.5",
                                    Span::new(slime_diagnostics::FileId(0), pos, pos + 1),
                                    "}}",
                                ));
                                j += 1;
                            }
                            _ => j += 1,
                        }
                    }
                }
            }
            return;
        }
        edits.push(Suggestion::safe(
            "convert edition 0.4 literal brace string to raw string for exact edition 0.5 output",
            Span::new(slime_diagnostics::FileId(0), open as u32, close as u32),
            format!("r\"{raw}\""),
        ));
    });
    if let Some(err) = refusal {
        return Err(err);
    }
    Ok(edits)
}

/// Computes a formatting- and comment-preserving byte replacement to set
/// `[package] edition = "<target>"` in `slime.toml`.
fn plan_manifest_edition_edit(
    text: &str,
    target: Edition,
) -> Result<Option<(usize, usize, String)>, String> {
    let mut in_package = false;
    let mut pkg_header_insert: Option<(usize, &'static str)> = None;
    let mut offset = 0usize;

    for chunk in text.split_inclusive('\n') {
        let (line, eol) = if let Some(s) = chunk.strip_suffix("\r\n") {
            (s, "\r\n")
        } else if let Some(s) = chunk.strip_suffix('\n') {
            (s, "\n")
        } else {
            (chunk, "")
        };
        let code = strip_toml_comment(line).trim();
        if code.starts_with('[') && code.ends_with(']') {
            if code == "[package]" {
                in_package = true;
                pkg_header_insert = Some((offset + chunk.len(), if eol.is_empty() { "\n" } else { eol }));
            } else {
                in_package = false;
            }
        } else if in_package {
            if let Some((lhs, rhs)) = line.split_once('=') {
                if lhs.trim() == "edition" {
                    let rhs_start = offset + lhs.len() + 1;
                    let ws_len = rhs.len() - rhs.trim_start().len();
                    let val_start = rhs_start + ws_len;
                    let rest = &rhs[ws_len..];
                    let Some(quote) = rest.chars().next().filter(|&c| c == '"' || c == '\'') else {
                        return Err("`[package] edition` in `slime.toml` must be a quoted string".to_owned());
                    };
                    let Some(end_rel) = rest[1..].find(quote) else {
                        return Err("unterminated `[package] edition` string in `slime.toml`".to_owned());
                    };
                    let val_inner = &rest[1..1 + end_rel];
                    let effective_matches = val_inner == target.as_str()
                        || (target == Edition::V04 && val_inner == "2026");
                    if effective_matches {
                        return Ok(None);
                    }
                    return Ok(Some((
                        val_start + 1,
                        val_start + 1 + end_rel,
                        target.as_str().to_owned(),
                    )));
                }
            }
        }
        offset += chunk.len();
    }

    if let Some((insert_at, eol)) = pkg_header_insert {
        let prefix = if insert_at == text.len() && !text.ends_with('\n') {
            eol
        } else {
            ""
        };
        return Ok(Some((
            insert_at,
            insert_at,
            format!("{prefix}edition = \"{}\"{eol}", target.as_str()),
        )));
    }
    Ok(None)
}

fn strip_toml_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn add_console_uses_for_spans(
    source: &str,
    edition: Edition,
    target_spans: &BTreeSet<(u32, u32)>,
) -> (String, Vec<Suggestion>) {
    if target_spans.is_empty() {
        return (source.to_owned(), Vec::new());
    }
    let parsed = slime_syntax::parse_with_edition(slime_diagnostics::FileId(0), source, edition);
    if parsed.diagnostics.has_errors() {
        return (source.to_owned(), Vec::new());
    }
    let starts: BTreeSet<u32> = target_spans.iter().map(|(s, _)| *s).collect();
    let mut edits = Vec::new();
    collect_console_span_edits(&parsed.module.items, source, &starts, &mut edits);
    if edits.is_empty() {
        return (source.to_owned(), Vec::new());
    }
    apply_non_overlapping_edits(source, &edits)
}

fn collect_console_span_edits(
    items: &[slime_syntax::ast::Item],
    source: &str,
    starts: &BTreeSet<u32>,
    edits: &mut Vec<Suggestion>,
) {
    for item in items {
        match &item.kind {
            slime_syntax::ast::ItemKind::Fn(f) => {
                if !matches!(item.vis, slime_syntax::ast::Visibility::Public(_))
                    || f.name.name == "main"
                    || f.body.is_none()
                    || !starts.contains(&item.span.start)
                {
                    continue;
                }
                if let Some(needs) = &f.needs {
                    let already = needs.capabilities.iter().any(|p| {
                        p.segments.first().is_some_and(|seg| seg.ident.name == "Console")
                    });
                    if already {
                        continue;
                    }
                    let close = needs.span.end.saturating_sub(1);
                    let prefix = source.get(..close as usize).unwrap_or("").trim_end();
                    let insert_at = if needs.capabilities.is_empty() {
                        needs.span.start + "uses {".len() as u32
                    } else {
                        prefix.len() as u32
                    };
                    let replacement = if needs.capabilities.is_empty() {
                        " Console ".to_owned()
                    } else if prefix.ends_with(',') {
                        " Console".to_owned()
                    } else {
                        ", Console".to_owned()
                    };
                    let end_at = if needs.capabilities.is_empty() {
                        close
                    } else {
                        insert_at
                    };
                    edits.push(Suggestion {
                        span: Span::new(slime_diagnostics::FileId(0), insert_at, end_at),
                        replacement,
                        message: format!("add `Console` effect to `pub fn {}`", f.name.name),
                        applicability: Applicability::MachineApplicable,
                    });
                } else if let Some(body) = &f.body {
                    edits.push(Suggestion {
                        span: Span::new(slime_diagnostics::FileId(0), body.span.start, body.span.start),
                        replacement: "uses { Console } ".to_owned(),
                        message: format!("add `Console` effect to `pub fn {}`", f.name.name),
                        applicability: Applicability::MachineApplicable,
                    });
                }
            }
            slime_syntax::ast::ItemKind::Impl(imp) => {
                collect_console_span_edits(&imp.items, source, starts, edits);
            }
            slime_syntax::ast::ItemKind::Mod(m) => {
                if let Some(body) = &m.body {
                    collect_console_span_edits(body, source, starts, edits);
                }
            }
            _ => {}
        }
    }
}

/// Checks a single source file through frontend + HIR import check + MIR verification.
pub(crate) fn check_source_full(file_name: &str, source: &str) -> (SourceMap, Vec<Diagnostic>) {
    let edition = match slime_pkg::Manifest::source_edition(Path::new(file_name)) {
        Ok(edition) => edition,
        Err(e) => return (SourceMap::new(), vec![Diagnostic::error(e).with_code("E0201")]),
    };
    check_source_full_with_edition(file_name, source, edition)
}

fn check_source_full_with_edition(
    file_name: &str,
    source: &str,
    edition: Edition,
) -> (SourceMap, Vec<Diagnostic>) {
    let mut sources = SourceMap::new();
    let fid = sources.add_file(file_name, source);
    slime_hir::register_std_sources(&mut sources);
    let mut db = SlimeDb::new();
    let rep = db.set_file_with_edition(file_name, source, slime_pkg::TargetKind::Native, edition);
    // `db.diagnostics` already synthesizes suggestions using the full semantic FixContext.
    let mut diags = db.diagnostics(rep.file);
    if let Some(hir) = db.hir(rep.file) {
        let mut import_diags = Vec::new();
        slime_hir::check_unresolved_imports(hir, &mut import_diags);
        if !import_diags.is_empty() {
            synthesize_suggestions(&mut import_diags, &sources, &FixContext::default());
            diags.extend(import_diags);
        }
    }
    append_mir_diagnostics(&db, rep.file, fid, file_name, &sources, &mut diags);
    (sources, diags)
}

fn error_count(diags: &[Diagnostic]) -> usize {
    diags.iter().filter(|d| d.severity == Severity::Error).count()
}

/// Applies safe, verified autofixes (and optional `--edition 0.5` brace/effect migration) in memory.
#[cfg(test)]
pub(crate) fn fix_source(file_name: &str, source: &str, edition: Option<Edition>) -> FixFileReport {
    fix_source_with_braces(file_name, source, edition, edition == Some(Edition::V05), None)
}

fn fix_source_with_braces(
    file_name: &str,
    source: &str,
    edition: Option<Edition>,
    migrate_braces: bool,
    double_brace_mode: Option<DoubleBraceMode>,
) -> FixFileReport {
    let check_edition = edition
        .or_else(|| slime_pkg::Manifest::source_edition(Path::new(file_name)).ok())
        .unwrap_or(Edition::V05);
    let empty = BTreeSet::new();
    fix_with_checker(
        file_name,
        source,
        check_edition,
        edition,
        migrate_braces,
        double_brace_mode,
        &empty,
        true,
        |src| check_source_full_with_edition(file_name, src, check_edition),
    )
}

#[allow(clippy::too_many_arguments)]
fn fix_with_checker(
    file_name: &str,
    source: &str,
    parse_edition: Edition,
    edition: Option<Edition>,
    migrate_braces: bool,
    double_brace_mode: Option<DoubleBraceMode>,
    extra_console_spans: &BTreeSet<(u32, u32)>,
    run_phase2: bool,
    mut check_fn: impl FnMut(&str) -> (SourceMap, Vec<Diagnostic>),
) -> FixFileReport {
    let (_sm0, initial_diags) = check_fn(source);
    let errors_before = error_count(&initial_diags);
    #[cfg(test)]
    let had_suggestions = initial_diags.iter().any(|d| !d.suggestions.is_empty());

    let mut current = source.to_owned();
    let mut current_diags = initial_diags;
    let mut current_errors = errors_before;
    let mut applied: Vec<Suggestion> = Vec::new();
    let mut skipped = 0usize;
    let mut edition_edits = 0usize;

    // 1. Optional `--edition 0.5` migration:
    //    - apply cross-file Console spans on original offsets first (before brace edits shift bytes)
    //    - escape unescaped literal braces when upgrading from <0.5
    //    - run single-file HIR Console rewrite idempotently
    if edition == Some(Edition::V05) {
        if !extra_console_spans.is_empty() {
            let (cross_candidate, cross_edits) =
                add_console_uses_for_spans(&current, parse_edition, extra_console_spans);
            if !cross_edits.is_empty() && cross_candidate != current {
                let (_, cand_diags) = check_fn(&cross_candidate);
                let cand_errors = error_count(&cand_diags);
                if cand_errors <= current_errors {
                    edition_edits += cross_edits.len();
                    applied.extend(cross_edits);
                    current = cross_candidate;
                    current_diags = cand_diags;
                    current_errors = cand_errors;
                } else {
                    skipped += cross_edits.len();
                }
            }
        }
        if migrate_braces {
            if let Some(mode) = double_brace_mode {
                match plan_v04_double_brace_edits(file_name, &current, mode) {
                    Ok(raw_edits) if !raw_edits.is_empty() => {
                        let (candidate, accepted) = apply_non_overlapping_edits(&current, &raw_edits);
                        if candidate != current {
                            let (_, cand_diags) = check_fn(&candidate);
                            let cand_errors = error_count(&cand_diags);
                            if cand_errors <= current_errors {
                                edition_edits += accepted.len();
                                applied.extend(accepted);
                                current = candidate;
                                current_diags = cand_diags;
                                current_errors = cand_errors;
                            } else {
                                skipped += accepted.len();
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(msg) => {
                        current_diags.push(Diagnostic::error(msg).with_code("E0201"));
                        current_errors = error_count(&current_diags);
                        skipped += 1;
                    }
                }
            }
            let mut sm = SourceMap::new();
            let fid = sm.add_file(file_name, &current);
            let brace_edits = synthesize_edition_05_brace_edits(&current, fid);
            if !brace_edits.is_empty() {
                let (candidate, accepted) = apply_non_overlapping_edits(&current, &brace_edits);
                if candidate != current {
                    let (_, cand_diags) = check_fn(&candidate);
                    let cand_errors = error_count(&cand_diags);
                    if cand_errors <= current_errors {
                        edition_edits += accepted.len();
                        applied.extend(accepted);
                        current = candidate;
                        current_diags = cand_diags;
                        current_errors = cand_errors;
                    } else {
                        skipped += accepted.len();
                    }
                }
            }
        }
        let (console_candidate, console_edits) =
            slime_check::rewrite_console_uses(&current, Edition::V05);
        if !console_edits.is_empty() && console_candidate != current {
            let (_, cand_diags) = check_fn(&console_candidate);
            let cand_errors = error_count(&cand_diags);
            if cand_errors <= current_errors {
                let mut csm = SourceMap::new();
                let cfid = csm.add_file(file_name, &current);
                edition_edits += console_edits.len();
                applied.extend(console_edits.into_iter().map(|e| Suggestion {
                    span: Span::new(cfid, e.span.start, e.span.end),
                    replacement: e.replacement,
                    message: format!("add `Console` effect to `pub fn {}`", e.fn_name),
                    applicability: Applicability::MachineApplicable,
                }));
                current = console_candidate;
                current_diags = cand_diags;
                current_errors = cand_errors;
            } else {
                skipped += console_edits.len();
            }
        }
    }

    // 2. Iterative verified `Safe` diagnostic fixes: retain only edits that strictly reduce errors.
    for _ in 0..MAX_FIX_ROUNDS {
        if !run_phase2 || current_errors == 0 {
            break;
        }
        let safe_edits: Vec<Suggestion> = current_diags
            .iter()
            .flat_map(|d| d.suggestions.iter())
            .filter(|s| s.is_safe())
            .cloned()
            .collect();
        let unsafe_count: usize = current_diags
            .iter()
            .flat_map(|d| d.suggestions.iter())
            .filter(|s| !s.is_safe())
            .count();
        if safe_edits.is_empty() {
            skipped += unsafe_count;
            break;
        }

        let (batch_src, batch_accepted) = apply_non_overlapping_edits(&current, &safe_edits);
        if batch_src != current {
            let (_, batch_diags) = check_fn(&batch_src);
            let batch_errors = error_count(&batch_diags);
            if batch_errors < current_errors {
                applied.extend(batch_accepted);
                current = batch_src;
                current_diags = batch_diags;
                current_errors = batch_errors;
                continue;
            }
        }

        // Combined batch did not strictly reduce errors; probe single edits greedily.
        let mut improved = false;
        for edit in &safe_edits {
            let (cand_src, cand_accepted) =
                apply_non_overlapping_edits(&current, std::slice::from_ref(edit));
            if cand_src == current || cand_accepted.is_empty() {
                continue;
            }
            let (_, cand_diags) = check_fn(&cand_src);
            let cand_errors = error_count(&cand_diags);
            if cand_errors < current_errors {
                applied.extend(cand_accepted);
                current = cand_src;
                current_diags = cand_diags;
                current_errors = cand_errors;
                improved = true;
                break;
            }
        }
        if !improved {
            skipped += safe_edits.len() + unsafe_count;
            break;
        }
    }

    let hints: Vec<Suggestion> = current_diags
        .iter()
        .flat_map(|d| d.suggestions.iter())
        .filter(|s| !s.is_safe())
        .cloned()
        .collect();

    FixFileReport {
        file: file_name.to_owned(),
        original: source.to_owned(),
        rewritten: current,
        errors_before,
        errors_after: current_errors,
        #[cfg(test)]
        had_suggestions,
        applied,
        hints,
        skipped,
        edition_edits,
    }
}

pub(crate) fn collect_target_files(raw: &str) -> Result<Vec<PathBuf>, String> {
    collect_target_files_with_manifest(raw).map(|(files, _)| files)
}

fn package_manifest_if_pkg(dir: &Path) -> Option<PathBuf> {
    let manifest = dir.join("slime.toml");
    if !manifest.is_file() {
        return None;
    }
    slime_pkg::Manifest::load(&manifest)
        .ok()
        .is_some_and(|mf| mf.package.is_some())
        .then_some(manifest)
}

fn collect_target_files_with_manifest(raw: &str) -> Result<(Vec<PathBuf>, Option<PathBuf>), String> {
    let p = Path::new(raw);
    if p.is_file() {
        if p.file_name().and_then(|n| n.to_str()) == Some("slime.toml") {
            let dir = p.parent().unwrap_or_else(|| Path::new("."));
            return Ok((collect_slime_dir(dir)?, package_manifest_if_pkg(dir)));
        }
        return Ok((vec![p.to_path_buf()], None));
    }
    if p.is_dir() {
        return Ok((collect_slime_dir(p)?, package_manifest_if_pkg(p)));
    }
    Err(format!("path `{raw}` does not exist"))
}

fn collect_slime_dir(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let src_dir = dir.join("src");
    if src_dir.is_dir() {
        walk_slime(&src_dir, &mut out)?;
        let tests_dir = dir.join("tests");
        if tests_dir.is_dir() {
            walk_slime(&tests_dir, &mut out)?;
        }
    } else {
        walk_slime(dir, &mut out)?;
    }
    out.sort();
    if out.is_empty() {
        return Err(format!("no `.slime` files found under `{}`", dir.display()));
    }
    Ok(out)
}

fn walk_slime(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory `{}`: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read dir entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            if matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some("target" | ".git" | "node_modules" | ".blood" | "dist")
            ) || path.join("slime.toml").is_file()
            {
                continue;
            }
            walk_slime(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("slime") {
            out.push(path);
        }
    }
    Ok(())
}

fn render_human(reports: &[FixFileReport], plan: bool) -> String {
    let mut out = String::new();
    for r in reports {
        if r.applied.is_empty() {
            if r.errors_after == 0 {
                out.push_str(&format!("ok: {} (0 errors, 0 edits)\n", r.file));
            } else {
                out.push_str(&format!(
                    "unchanged: {} ({} error(s), {} suggestion(s) skipped)\n",
                    r.file, r.errors_after, r.skipped
                ));
            }
            for hint in &r.hints {
                out.push_str(&format!(
                    "  hint: [{}..{}] {} => {:?} (not applied)\n",
                    hint.span.start, hint.span.end, hint.message, hint.replacement
                ));
            }
            continue;
        }
        let verb = if plan {
            "plan"
        } else if r.errors_after == 0 {
            "fixed"
        } else {
            "partial"
        };
        out.push_str(&format!(
            "{verb}: {} ({} edit(s), {} -> {} error(s), {} skipped)\n",
            r.file,
            r.applied.len(),
            r.errors_before,
            r.errors_after,
            r.skipped
        ));
        for edit in &r.applied {
            out.push_str(&format!(
                "  - [{}..{}] {} => {:?}\n",
                edit.span.start, edit.span.end, edit.message, edit.replacement
            ));
        }
        for hint in &r.hints {
            out.push_str(&format!(
                "  hint: [{}..{}] {} => {:?} (not applied)\n",
                hint.span.start, hint.span.end, hint.message, hint.replacement
            ));
        }
    }
    out
}

pub(crate) fn render_json(reports: &[FixFileReport], plan: bool, edition: Option<Edition>) -> String {
    let edition = match edition {
        Some(ed) => format!("\"{}\"", ed.as_str()),
        None => "null".to_owned(),
    };
    let files_json: Vec<String> = reports
        .iter()
        .map(|r| {
            let edits_json: Vec<String> = r
                .applied
                .iter()
                .map(|e| {
                    let tier = if e.is_safe() { "safe" } else { "needs-review" };
                    format!(
                        r#"{{"file":"{}","byte_range":[{},{}],"replacement":"{}","message":"{}","tier":"{tier}","safe":{}}}"#,
                        json_escape(&r.file),
                        e.span.start,
                        e.span.end,
                        json_escape(&e.replacement),
                        json_escape(&e.message),
                        e.is_safe(),
                    )
                })
                .collect();
            format!(
                r#"{{"file":"{}","changed":{},"errors_before":{},"errors_after":{},"applied":{},"skipped":{},"edition_edits":{},"edits":[{}]}}"#,
                json_escape(&r.file),
                r.rewritten != r.original,
                r.errors_before,
                r.errors_after,
                r.applied.len(),
                r.skipped,
                r.edition_edits,
                edits_json.join(","),
            )
        })
        .collect();
    format!(
        r#"{{"schema_version":1,"plan":{plan},"edition":{edition},"files":[{}]}}"#,
        files_json.join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_300_broken_corpus() -> Vec<(String, String)> {
        let mut cases = Vec::with_capacity(320);
        // 1. E0008: `::` -> `.` (30 cases)
        for i in 0..30 {
            cases.push((
                format!("e0008_{i}.slime"),
                format!("enum Mode_{i} {{ A, B, C }}\nfn f_{i}() -> Mode_{i} {{ Mode_{i}::A }}\n"),
            ));
        }
        // 2. E0406: missing call-site `mut` (30 cases)
        for i in 0..30 {
            cases.push((
                format!("e0406_{i}.slime"),
                format!(
                    "fn bump_{i}(mut v: i32) {{ v += {i} }}\nfn f_{i}() -> i32 {{ let mut x = {i}\n bump_{i}(x)\n x }}\n"
                ),
            ));
        }
        // 3. E0405: missing `let mut` on local reassignment (25 cases)
        for i in 0..25 {
            cases.push((
                format!("e0405_{i}.slime"),
                format!("fn f_{i}() -> i32 {{ let x = {i}\n x = x + 1\n x }}\n"),
            ));
        }
        // 4. E0301: numeric conversions (`.to_i32()`, `.to_i64()`, `.to_u32()`, `.to_usize()`, `.to_f32()`, `.to_f64()`) (36 cases)
        let pairs = [
            ("i32", "i64"),
            ("i64", "i32"),
            ("u32", "usize"),
            ("usize", "u32"),
            ("f32", "f64"),
            ("f64", "f32"),
        ];
        for i in 0..36 {
            let (dst, src) = pairs[i % pairs.len()];
            cases.push((
                format!("e0301_{i}.slime"),
                format!("fn f_{i}(x: {src}) -> {dst} {{ x }}\n"),
            ));
        }
        // 5. E0211: identifier typos ("did you mean") (30 cases)
        for i in 0..30 {
            cases.push((
                format!("e0211_{i}.slime"),
                format!("fn f_{i}() -> i32 {{ let count_{i} = {i}\n coutn_{i} }}\n"),
            ));
        }
        // 6. E0305: enum variant typos (20 cases)
        for i in 0..20 {
            cases.push((
                format!("e0305_{i}.slime"),
                format!("enum Color_{i} {{ Alpha, Beta }}\nfn f_{i}() -> Color_{i} {{ Color_{i}.Alhpa }}\n"),
            ));
        }
        // 7. E0306: struct field typos (20 cases)
        for i in 0..20 {
            cases.push((
                format!("e0306_{i}.slime"),
                format!("struct Vec_{i} {{ pos_x: i32, pos_y: i32 }}\nfn f_{i}(p: Vec_{i}) -> i32 {{ p.pso_x }}\n"),
            ));
        }
        // 8. E0307: missing struct field (15 cases)
        for i in 0..15 {
            cases.push((
                format!("e0307_{i}.slime"),
                format!("struct Pt_{i} {{ x: i32, y: i32 }}\nfn f_{i}() -> Pt_{i} {{ Pt_{i} {{ x: {i} }} }}\n"),
            ));
        }
        // 9. E0200: attribute with unwanted args (15 cases)
        for i in 0..15 {
            cases.push((
                format!("e0200_{i}.slime"),
                format!("@copy({i}) struct S_{i} {{ x: i32 }}\nfn f_{i}() -> i32 {{ {i} }}\n"),
            ));
        }
        // 10. E0203..E0206/E0215: GPU attribute fixes (20 cases)
        for i in 0..5 {
            cases.push((
                format!("e0203_{i}.slime"),
                format!("@gpu(vertex) fn v_{i}(@location(bad) p: vec2) -> vec4 {{ vec4(p.x, p.y, 0.0, 1.0) }}\n"),
            ));
            cases.push((
                format!("e0205_{i}.slime"),
                format!("@gpu(compute) @workgroup_size(1) fn k_{i}(@storage(bad) buf: [f32]) {{}}\n"),
            ));
            cases.push((
                format!("e0206_{i}.slime"),
                format!("@gpu(compute) @workgroup_size(0) fn k_{i}() {{}}\n"),
            ));
            cases.push((
                format!("e0215_{i}.slime"),
                format!("@gpu(compute) @workgroup_size(1) fn k_{i}(@binding(9, 0) @storage(read) buf: [f32]) {{}}\n"),
            ));
        }
        // 11. E0315: forbidden capability on `@step` (10 cases)
        for i in 0..10 {
            cases.push((
                format!("e0315_{i}.slime"),
                format!("@world struct W_{i} {{ t: i32 }}\n@step fn step_{i}(mut w: W_{i}) uses {{ Gpu }} {{ w.t += 1 }}\n"),
            ));
        }
        // 12. E0315: public boundaries must declare effects inferred for private helpers.
        for i in 0..20 {
            let private = format!("fn need_{i}() uses {{ Clock }} {{}}\nfn caller_{i}() {{ need_{i}() }}\n");
            let name = format!("ecap_{i}.slime");
            let inferred = fix_source(&name, &private, None);
            assert_eq!(inferred.errors_before, 0, "{name}");
            assert_eq!(inferred.rewritten, private);
            let public = private.replace("fn caller_", "pub fn caller_");
            let fixed = fix_source(&name, &public, None);
            assert!(fixed.errors_before > 0 && fixed.had_suggestions, "{name}");
            assert_eq!(fixed.errors_after, 0, "{name}");
            cases.push((name, public));
        }
        // 13. E0401: `@copy` on struct with owning field (15 cases)
        for i in 0..15 {
            cases.push((
                format!("e0401_{i}.slime"),
                format!("@copy struct Bad_{i} {{ label: String }}\nfn f_{i}() -> i32 {{ {i} }}\n"),
            ));
        }
        // 14. E_LINEAR_COPY: `@linear @copy` (10 cases)
        for i in 0..10 {
            cases.push((
                format!("elincopy_{i}.slime"),
                format!("@linear @copy struct Tok_{i} {{ id: i32 }}\nfn f_{i}() -> i32 {{ {i} }}\n"),
            ));
        }
        // 15. E0005 / trailing-dot float / E0312 / E0001 (20 cases)
        for i in 0..5 {
            cases.push((
                format!("e0005_{i}.slime"),
                format!("fn f_{i}() -> f64 {{ 1.0e }}\n"),
            ));
            cases.push((
                format!("floatdot_{i}.slime"),
                format!("fn f_{i}() -> f64 {{ 1. }}\n"),
            ));
            cases.push((
                format!("e0312_{i}.slime"),
                format!("enum E_{i} {{ A, B }}\nfn f_{i}(e: E_{i}) -> i32 {{ match e {{ E_{i}.A => 1 }} }}\n"),
            ));
            cases.push((
                format!("e0001_{i}.slime"),
                format!("fn f_{i}() -> i32 {{ $ {i} }}\n"),
            ));
        }
        // 16. E0310 method typo (10 cases)
        for i in 0..10 {
            cases.push((
                format!("e0310_{i}.slime"),
                format!("struct Box_{i} {{ val: i32 }}\nimpl Box_{i} {{ fn compute(self) -> i32 {{ self.val }} }}\nfn f_{i}(b: Box_{i}) -> i32 {{ b.compuet() }}\n"),
            ));
        }
        assert!(cases.len() >= 300, "corpus has {} cases", cases.len());
        cases
    }

    #[test]
    fn fix_corpus_300_programs_meets_suggestion_and_repair_thresholds() {
        let corpus = build_300_broken_corpus();
        let total = corpus.len();
        let mut with_suggestions = 0usize;
        let mut deterministic_total = 0usize;
        let mut clean_after_fix = 0usize;
        let mut unfixed_samples = Vec::new();
        let mut no_sugg_samples = Vec::new();

        for (name, src) in &corpus {
            let rep = fix_source(name, src, None);
            assert!(
                rep.errors_before > 0,
                "corpus program {name} compiled cleanly before fix:\n{src}"
            );
            if rep.had_suggestions {
                with_suggestions += 1;
            } else if no_sugg_samples.len() < 12 {
                let (_, ds) = check_source_full(name, src);
                let info: Vec<_> = ds.iter().map(|d| format!("{:?}: {}", d.code, d.message)).collect();
                no_sugg_samples.push(format!("{name}: {info:?}"));
            }
            let is_fuzzy_typo = ["e0211_", "e0305_", "e0306_", "e0310_"]
                .iter()
                .any(|p| name.starts_with(p));
            if is_fuzzy_typo {
                assert_eq!(rep.rewritten, *src, "fuzzy typo {name} must not be auto-rewritten");
                assert!(!rep.hints.is_empty(), "fuzzy typo {name} should keep its hint");
                continue;
            }
            deterministic_total += 1;
            if rep.errors_after == 0 {
                clean_after_fix += 1;
            } else if unfixed_samples.len() < 12 {
                unfixed_samples.push(format!("{name} ({} -> {})", rep.errors_before, rep.errors_after));
            }
        }

        let sugg_pct = with_suggestions * 100 / total;
        let clean_pct = clean_after_fix * 100 / deterministic_total;
        assert!(
            with_suggestions * 10 >= total * 9,
            "suggestions {with_suggestions}/{total} ({sugg_pct}%) < 90%; samples:\n{}",
            no_sugg_samples.join("\n")
        );
        assert!(
            clean_after_fix >= 196,
            "clean after fix {clean_after_fix}/{deterministic_total} ({clean_pct}%) < baseline 196 deterministic repairs; samples:\n{}",
            unfixed_samples.join("\n")
        );
    }

    #[test]
    fn fix_never_modifies_compiling_programs_and_edition_05_is_idempotent() {
        let compiling_fixtures = [
            "fn add(a: i32, b: i32) -> i32 { a + b }\n",
            "@copy struct Pt { x: f32, y: f32 }\nfn dot(a: Pt, b: Pt) -> f32 { a.x * b.x + a.y * b.y }\n",
            "enum Mode { Idle, Run(i32) }\nfn val(m: Mode) -> i32 { match m { Mode.Idle => 0, Mode.Run(n) => n } }\n",
            "fn greet() -> str { \"hello {{world}}\" }\n",
            "fn greet_num(world: i32) -> String { \"hello {world}\" }\n",
            "@world struct W { t: i32 }\n@step fn step(mut w: W) { w.t += 1 }\n",
        ];
        for (i, src) in compiling_fixtures.iter().enumerate() {
            let rep = fix_source(&format!("ok_{i}.slime"), src, None);
            assert_eq!(rep.errors_before, 0, "fixture {i} should compile");
            assert_eq!(rep.errors_after, 0);
            assert_eq!(rep.rewritten, *src, "fix modified compiling fixture {i}");
            assert!(rep.applied.is_empty());
        }

        let ed_src = "fn msg() -> str { \"literal {brace} and {{already}} and \\u{41}\" }\n/* {comment} */\nfn ch() -> char { '{' }\n";
        let once = fix_source("ed.slime", ed_src, Some(Edition::V05));
        assert_eq!(once.errors_after, 0, "ed diags: {:?}", check_source_full("ed.slime", &once.rewritten).1);
        assert!(
            once.rewritten.contains("\"literal {{brace}} and {{already}} and \\u{41}\""),
            "got: {}",
            once.rewritten
        );
        assert!(once.rewritten.contains("/* {comment} */"));
        assert!(once.rewritten.contains("let") || once.rewritten.contains("'{'"));
        let twice = fix_source("ed.slime", &once.rewritten, Some(Edition::V05));
        assert_eq!(twice.rewritten, once.rewritten, "edition 0.5 migration must be idempotent");
        assert_eq!(twice.edition_edits, 0);
    }
}
