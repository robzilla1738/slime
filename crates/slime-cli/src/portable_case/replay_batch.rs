//! Parallel offline replay of a candidate against saved request histories.
//!
//! Groups differences deterministically by cause, classifies each cause group as
//! `wanted`, `unwanted`, or `missing_evidence` under an explicit approval policy,
//! refuses to guess or approve unrecorded external effects, and enforces a strict
//! deployment gate exit code:
//! - `0`: all runs passed (or every diff group is explicitly approved as `wanted`)
//! - `1`: at least one unwanted failure regression group
//! - `2`: unapproved `diff_for_review` group (no hard failure)
//! - `4`: missing evidence / unrecorded world query (never guessed or waived)
use crate::portable_case;
use slime_replay::compact_ring::{recover_ring, SLMRNG01_MAGIC};
use slime_replay::mini_json::Json;
use slime_replay::request_proof::{
    judge_request_proof, DiagnosisReport, ProofContract, EXIT_DIFF_FOR_REVIEW, EXIT_FAIL,
    EXIT_INCONCLUSIVE, EXIT_PASS,
};
use slime_replay::request_run::RequestArchive;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static NATIVE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) const HIST_MAGIC: &[u8; 8] = b"SLMHST01";
const MAX_HIST_BYTES: usize = 256 * 1024 * 1024;
const MAX_RUN_ENTRY_BYTES: usize = 64 * 1024 * 1024;
const SAMPLE_LIMIT: usize = 5;

/// Approval policy marking deterministic cause keys as wanted or unwanted.
/// Inconclusive / missing-evidence keys can never be marked wanted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CauseApprovalPolicy {
    pub wanted: BTreeMap<String, String>,
    pub unwanted: BTreeMap<String, String>,
}

impl CauseApprovalPolicy {
    fn strip_toml_comment(line: &str) -> &str {
        let mut in_quote = false;
        let mut escaped = false;
        for (idx, ch) in line.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if in_quote {
                match ch {
                    '\\' => escaped = true,
                    '"' => in_quote = false,
                    _ => {}
                }
            } else if ch == '"' {
                in_quote = true;
            } else if ch == '#' {
                return &line[..idx];
            }
        }
        line
    }

    fn parse_toml_str(raw: &str, line_no: usize) -> Result<String, String> {
        let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
            return Err(format!("approval:{line_no}: expected double-quoted string"));
        };
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch != '\\' {
                out.push(ch);
                continue;
            }
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                _ => return Err(format!("approval:{line_no}: invalid string escape")),
            }
        }
        Ok(out)
    }

    pub(crate) fn parse_toml(src: &str) -> Result<Self, String> {
        let mut policy = Self::default();
        let mut section = String::new();
        let mut sections = BTreeSet::new();
        for (idx, raw) in src.lines().enumerate() {
            let line_no = idx + 1;
            let line = Self::strip_toml_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = sec.trim().to_owned();
                if !matches!(section.as_str(), "wanted" | "unwanted") {
                    return Err(format!("approval:{line_no}: unknown section [{section}]"));
                }
                if !sections.insert(section.clone()) {
                    return Err(format!("approval:{line_no}: duplicate section [{section}]"));
                }
                continue;
            }
            let Some((lhs, rhs)) = line.split_once('=') else {
                return Err(format!("approval:{line_no}: expected `cause_key = \"reason\"`"));
            };
            let key_raw = lhs.trim();
            let key = if key_raw.starts_with('"') {
                Self::parse_toml_str(key_raw, line_no)?
            } else {
                return Err(format!("approval:{line_no}: quote cause_key `{key_raw}`"));
            };
            if key.trim().is_empty() {
                return Err(format!("approval:{line_no}: empty cause_key"));
            }
            let reason = Self::parse_toml_str(rhs.trim(), line_no)?;
            if policy.wanted.contains_key(&key) || policy.unwanted.contains_key(&key) {
                return Err(format!("approval:{line_no}: duplicate cause_key `{key}`"));
            }
            match section.as_str() {
                "wanted" => {
                    if key.starts_with("inconclusive|") {
                        return Err(format!(
                            "approval:{line_no}: cannot approve missing-evidence cause `{key}`"
                        ));
                    }
                    if reason.trim().is_empty() {
                        return Err(format!(
                            "approval:{line_no}: wanted cause `{key}` requires a non-empty reason"
                        ));
                    }
                    policy.wanted.insert(key, reason);
                }
                "unwanted" => {
                    policy.unwanted.insert(key, reason);
                }
                _ => {
                    return Err(format!(
                        "approval:{line_no}: entries must sit inside [wanted] or [unwanted]"
                    ));
                }
            }
        }
        Ok(policy)
    }
}

fn decode_history_pack(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    if bytes.len() < HIST_MAGIC.len() || !bytes.starts_with(HIST_MAGIC) {
        return Err("invalid SLMHST01 magic".into());
    }
    if bytes.len() > MAX_HIST_BYTES {
        return Err("SLMHST01 history pack exceeds byte limit".into());
    }
    let mut pos = HIST_MAGIC.len();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    while pos < bytes.len() {
        if bytes.len() - pos < 4 {
            return Err("truncated SLMHST01 entry id length".into());
        }
        let id_len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().map_err(|_| "bad len")?) as usize;
        pos += 4;
        if id_len == 0 || id_len > 512 || bytes.len() - pos < id_len + 4 {
            return Err("invalid or truncated SLMHST01 entry id".into());
        }
        let id = std::str::from_utf8(&bytes[pos..pos + id_len])
            .map_err(|e| format!("invalid UTF-8 run id in SLMHST01: {e}"))?
            .to_owned();
        pos += id_len;
        if !seen.insert(id.clone()) {
            return Err(format!("duplicate run id `{id}` in SLMHST01"));
        }
        let run_len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().map_err(|_| "bad len")?) as usize;
        pos += 4;
        if run_len > MAX_RUN_ENTRY_BYTES || bytes.len() - pos < run_len {
            return Err(format!("truncated or oversized run `{id}` in SLMHST01"));
        }
        out.push((id, bytes[pos..pos + run_len].to_vec()));
        pos += run_len;
    }
    Ok(out)
}

fn load_history(path: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    let p = Path::new(path);
    if p.is_dir() {
        let mut files = Vec::new();
        for entry in fs::read_dir(p).map_err(|e| format!("{path}: {e}"))? {
            let entry = entry.map_err(|e| format!("{path}: {e}"))?;
            let fp = entry.path();
            if !fp.is_file() {
                continue;
            }
            let ext = fp.extension().and_then(|s| s.to_str()).unwrap_or("");
            if matches!(ext, "slimerun" | "slimecase" | "slmrng") {
                files.push(fp);
            }
        }
        files.sort();
        let mut runs = Vec::with_capacity(files.len());
        for fp in files {
            let id = fp
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("run")
                .to_owned();
            let bytes = fs::read(&fp).map_err(|e| format!("{}: {e}", fp.display()))?;
            runs.push((id, bytes));
        }
        return Ok(runs);
    }
    let bytes = fs::read(p).map_err(|e| format!("{path}: {e}"))?;
    if bytes.starts_with(HIST_MAGIC) {
        return decode_history_pack(&bytes);
    }
    let id = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_owned();
    Ok(vec![(id, bytes)])
}

fn effect_signature(report: &DiagnosisReport) -> String {
    if report.verdict == "inconclusive" {
        if let Some(first) = report.missing_evidence.first() {
            return first.split(':').take(2).collect::<Vec<_>>().join(":");
        }
        return "missing_evidence".into();
    }
    if let Some(eff) = &report.first_wrong_effect {
        if let (Some(t), Some(pk), Some(c)) = (
            eff.get("table").and_then(Json::as_str),
            eff.get("pk").and_then(Json::as_str),
            eff.get("column").and_then(Json::as_str),
        ) {
            return format!("{t}.{pk}.{c}");
        }
        if let Some(kind) = eff.get("kind").and_then(Json::as_str) {
            return kind.to_owned();
        }
        if let Some(table) = eff.get("table").and_then(Json::as_str) {
            return format!("table:{table}");
        }
        if let Some(diffs) = eff.get("diffs").and_then(Json::as_arr) {
            let names: Vec<&str> = diffs.iter().filter_map(Json::as_str).collect();
            if !names.is_empty() {
                return names.join("+");
            }
        }
    }
    report.error_code.clone()
}

fn cause_key(report: &DiagnosisReport) -> (String, String, String) {
    let eff = effect_signature(report);
    let site = report
        .span
        .as_ref()
        .filter(|s| !s.func.is_empty())
        .map(|s| s.func.clone())
        .or_else(|| report.callers.last().cloned())
        .unwrap_or_else(|| "unknown".into());
    let key = format!("{}|{}|{}|{}", report.verdict, report.error_code, eff, site);
    (key, eff, site)
}

struct RunResult {
    run_id: String,
    verdict: String,
    exit_code: i32,
    error_code: String,
    cause_key: String,
    effect: String,
    site: String,
    expected: Option<Json>,
    actual: Option<Json>,
    detail: String,
    max_opens_exceeded: bool,
}

fn evaluate_one_run(
    mir: &slime_mir::Module,
    run_id: &str,
    raw: &[u8],
    external_contract: Option<&ProofContract>,
    external_contract_toml: Option<&str>,
    candidate_path: &str,
) -> RunResult {
    let decoded = if portable_case::is_slimecase(raw) {
        portable_case::decode_any(raw).map(|(run, text, max_opens)| (run.to_vec(), Some(text.to_owned()), max_opens))
    } else {
        Ok((raw.to_vec(), None, None))
    };
    let (run_bytes, embedded_contract, max_opens) = match decoded {
        Ok(x) => x,
        Err(e) => {
            return RunResult {
                run_id: run_id.to_owned(),
                verdict: "inconclusive".into(),
                exit_code: EXIT_INCONCLUSIVE,
                error_code: "E_INCONCLUSIVE_CORRUPT_CASE".into(),
                cause_key: "inconclusive|E_INCONCLUSIVE_CORRUPT_CASE|corrupt_case|decode".into(),
                effect: "corrupt_case".into(),
                site: "decode".into(),
                expected: None,
                actual: None,
                detail: e,
                max_opens_exceeded: false,
            };
        }
    };

    let archive = if run_bytes.starts_with(SLMRNG01_MAGIC) {
        match recover_ring(&run_bytes) {
            Ok(rec) => rec.to_request_archive(),
            Err(e) => {
                return RunResult {
                    run_id: run_id.to_owned(),
                    verdict: "inconclusive".into(),
                    exit_code: EXIT_INCONCLUSIVE,
                    error_code: "E_INCONCLUSIVE_TRUNCATED".into(),
                    cause_key: "inconclusive|E_INCONCLUSIVE_TRUNCATED|ring_decode|decode".into(),
                    effect: "ring_decode".into(),
                    site: "decode".into(),
                    expected: None,
                    actual: None,
                    detail: e,
                    max_opens_exceeded: false,
                };
            }
        }
    } else {
        match RequestArchive::decode(&run_bytes) {
            Ok(a) => a,
            Err(e) => {
                let code = if e.contains("format_version") || e.contains("schema") {
                    "E_INCONCLUSIVE_UNKNOWN_SCHEMA"
                } else {
                    "E_INCONCLUSIVE_TRUNCATED"
                };
                return RunResult {
                    run_id: run_id.to_owned(),
                    verdict: "inconclusive".into(),
                    exit_code: EXIT_INCONCLUSIVE,
                    error_code: code.into(),
                    cause_key: format!("inconclusive|{code}|archive_decode|decode"),
                    effect: "archive_decode".into(),
                    site: "decode".into(),
                    expected: None,
                    actual: None,
                    detail: e,
                    max_opens_exceeded: false,
                };
            }
        }
    };

    let parsed_embedded = match embedded_contract.as_deref() {
        Some(toml) => match ProofContract::parse_toml(toml) {
            Ok(c) => Some(c),
            Err(e) => {
                return RunResult {
                    run_id: run_id.to_owned(),
                    verdict: "inconclusive".into(),
                    exit_code: EXIT_INCONCLUSIVE,
                    error_code: "E_INCONCLUSIVE_UNKNOWN_SCHEMA".into(),
                    cause_key: "inconclusive|E_INCONCLUSIVE_UNKNOWN_SCHEMA|contract_parse|decode".into(),
                    effect: "contract_parse".into(),
                    site: "decode".into(),
                    expected: None,
                    actual: None,
                    detail: e,
                    max_opens_exceeded: false,
                };
            }
        },
        None => None,
    };
    let contract = parsed_embedded.as_ref().or(external_contract);

    // Native HTTP+SQLite recordings cannot be simulated inside the VM handler ABI;
    // delegate directly to `prove_recording_render` instead of guessing.
    if archive.header.schema_id == "native_http_sql_v1" {
        let seq = NATIVE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let id_hash = blake3::hash(run_id.as_bytes()).to_hex();
        let tmp = std::env::temp_dir().join(format!(
            "slime_batch_native_{}_{}_{}",
            std::process::id(),
            seq,
            &id_hash[..16]
        ));
        let _ = fs::write(&tmp, &run_bytes);
        let res = crate::v05_cli::request::prove_recording_render(
            &tmp.display().to_string(),
            candidate_path,
            &run_bytes,
            embedded_contract.as_deref().or(external_contract_toml),
            None,
            None,
            true,
        );
        let _ = fs::remove_file(&tmp);
        return match res {
            Ok((code, raw_json)) => match slime_replay::mini_json::parse(&raw_json) {
                Ok(j) => {
                    let verdict = j
                        .get("verdict")
                        .and_then(Json::as_str)
                        .unwrap_or("inconclusive")
                        .to_owned();
                    let error_code = j
                        .get("error_code")
                        .and_then(Json::as_str)
                        .unwrap_or("E_INCONCLUSIVE_MISSING_INPUT")
                        .to_owned();
                    let detail = j
                        .get("detail")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let is_inconclusive = code == EXIT_INCONCLUSIVE || verdict == "inconclusive";
                    let own_complete = j
                        .get("ownership")
                        .and_then(|o| o.get("complete"))
                        .and_then(Json::as_bool)
                        == Some(true);
                    let opened = j
                        .get("ownership")
                        .and_then(|o| o.get("opened"))
                        .and_then(Json::as_u64);
                    let over_opens = !is_inconclusive
                        && max_opens
                            .zip(opened)
                            .is_some_and(|(max, n)| own_complete && n > max);
                    if over_opens && verdict != "fail" {
                        return RunResult {
                            run_id: run_id.to_owned(),
                            verdict: "fail".into(),
                            exit_code: EXIT_FAIL,
                            error_code: "E_HANDLE_BUDGET".into(),
                            cause_key: "fail|E_HANDLE_BUDGET|handle_opens|bundle".into(),
                            effect: "handle_opens".into(),
                            site: "bundle".into(),
                            expected: max_opens.map(Json::Uint),
                            actual: opened.map(Json::Uint),
                            detail: format!(
                                "handle opens {} exceeded budget {}",
                                opened.unwrap_or(0),
                                max_opens.unwrap_or(0)
                            ),
                            max_opens_exceeded: true,
                        };
                    }
                    let eff = if is_inconclusive {
                        j.get("missing_evidence")
                            .and_then(Json::as_arr)
                            .and_then(|a| a.first())
                            .and_then(Json::as_str)
                            .map(|first| first.split(':').take(2).collect::<Vec<_>>().join(":"))
                            .unwrap_or_else(|| "missing_evidence".into())
                    } else {
                        j.get("first_wrong_effect")
                            .and_then(|e| {
                                e.get("column")
                                    .and_then(Json::as_str)
                                    .or_else(|| e.get("kind").and_then(Json::as_str))
                            })
                            .unwrap_or(&error_code)
                            .to_owned()
                    };
                    RunResult {
                        run_id: run_id.to_owned(),
                        cause_key: format!("{verdict}|{error_code}|{eff}|native_http_sql_v1"),
                        verdict,
                        exit_code: code,
                        error_code,
                        effect: eff,
                        site: "native_http_sql_v1".into(),
                        expected: j.get("expected").cloned(),
                        actual: j.get("actual").cloned(),
                        detail,
                        max_opens_exceeded: over_opens,
                    }
                }
                Err(e) => RunResult {
                    run_id: run_id.to_owned(),
                    verdict: "inconclusive".into(),
                    exit_code: EXIT_INCONCLUSIVE,
                    error_code: "E_INCONCLUSIVE_MISSING_INPUT".into(),
                    cause_key: "inconclusive|E_INCONCLUSIVE_MISSING_INPUT|report_parse|native_http_sql_v1".into(),
                    effect: "report_parse".into(),
                    site: "native_http_sql_v1".into(),
                    expected: None,
                    actual: None,
                    detail: e,
                    max_opens_exceeded: false,
                },
            },
            Err(e) => RunResult {
                run_id: run_id.to_owned(),
                verdict: "inconclusive".into(),
                exit_code: EXIT_INCONCLUSIVE,
                error_code: "E_INCONCLUSIVE_UNSUPPORTED_EFFECT".into(),
                cause_key: "inconclusive|E_INCONCLUSIVE_UNSUPPORTED_EFFECT|native_replay|native_http_sql_v1".into(),
                effect: "native_replay".into(),
                site: "native_http_sql_v1".into(),
                expected: None,
                actual: None,
                detail: e,
                max_opens_exceeded: false,
            },
        };
    }

    let cand_run = crate::v05_cli::request::execute_candidate_offline(mir, &archive, contract);
    let report = judge_request_proof(&archive, run_id, &cand_run, contract);
    let opened = report.ownership.get("opened").and_then(Json::as_u64);
    let own_complete = report.ownership.get("complete").and_then(Json::as_bool) == Some(true);
    let is_inconclusive = report.exit_code == EXIT_INCONCLUSIVE || report.verdict == "inconclusive";
    let over_opens = !is_inconclusive
        && max_opens
            .zip(opened)
            .is_some_and(|(max, n)| own_complete && n > max);
    if over_opens && report.verdict != "fail" {
        return RunResult {
            run_id: run_id.to_owned(),
            verdict: "fail".into(),
            exit_code: EXIT_FAIL,
            error_code: "E_HANDLE_BUDGET".into(),
            cause_key: "fail|E_HANDLE_BUDGET|handle_opens|bundle".into(),
            effect: "handle_opens".into(),
            site: "bundle".into(),
            expected: max_opens.map(Json::Uint),
            actual: opened.map(Json::Uint),
            detail: format!(
                "handle opens {} exceeded budget {}",
                opened.unwrap_or(0),
                max_opens.unwrap_or(0)
            ),
            max_opens_exceeded: true,
        };
    }
    let (key, eff, site) = cause_key(&report);
    RunResult {
        run_id: run_id.to_owned(),
        verdict: report.verdict,
        exit_code: report.exit_code,
        error_code: report.error_code,
        cause_key: key,
        effect: eff,
        site,
        expected: report.expected,
        actual: report.actual,
        detail: report.detail,
        max_opens_exceeded: over_opens,
    }
}

pub(crate) struct BatchArgs<'a> {
    pub history_path: &'a str,
    pub candidate_path: &'a str,
    pub expect_path: Option<&'a str>,
    pub policy_path: Option<&'a str>,
    pub jobs: Option<usize>,
    pub require_approved: bool,
    pub json: bool,
}

#[derive(Default)]
struct CauseGroup {
    verdict: String,
    error_code: String,
    effect: String,
    site: String,
    count: usize,
    sample_runs: Vec<String>,
    sample_expected: Option<Json>,
    sample_actual: Option<Json>,
    sample_detail: String,
}

pub(crate) fn run_batch(args: BatchArgs<'_>) -> Result<(i32, String), String> {
    let started = Instant::now();
    let runs = load_history(args.history_path)?;
    if runs.is_empty() {
        return Err("history contains zero saved runs".into());
    }
    let mut hist_hasher = blake3::Hasher::new();
    for (id, bytes) in &runs {
        hist_hasher.update(&(id.len() as u32).to_le_bytes());
        hist_hasher.update(id.as_bytes());
        hist_hasher.update(&(bytes.len() as u32).to_le_bytes());
        hist_hasher.update(bytes);
    }
    let history_blake3 = hist_hasher.finalize().to_string();

    let external_contract_toml = match args.expect_path {
        Some(p) => Some(fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?),
        None => None,
    };
    let external_contract = external_contract_toml
        .as_deref()
        .map(ProofContract::parse_toml)
        .transpose()?;
    let (policy, policy_sha256) = match args.policy_path {
        Some(p) => {
            let txt = fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?;
            let pol = CauseApprovalPolicy::parse_toml(&txt)?;
            (pol, Some(slime_pkg::encode_hex(&slime_pkg::sha256(txt.as_bytes()))))
        }
        None => (CauseApprovalPolicy::default(), None),
    };

    let (mir, candidate_sha256) = match crate::v05_cli::request::load_module(args.candidate_path) {
        Ok(x) => x,
        Err(e) => {
            let report = Json::obj([
                ("schema_version", Json::Uint(1)),
                ("command", Json::s("prove_history")),
                ("verdict", Json::s("inconclusive")),
                ("error_code", Json::s("E_INCONCLUSIVE_MISSING_INPUT")),
                ("exit_code", Json::Int(i64::from(EXIT_INCONCLUSIVE))),
                ("deploy_allowed", Json::Bool(false)),
                ("detail", Json::s(format!("candidate failed to compile: {e}"))),
                ("total_runs", Json::Uint(runs.len() as u64)),
            ]);
            return Ok((EXIT_INCONCLUSIVE, if args.json { report.to_compact() } else { format!("inconclusive: candidate failed to compile: {e}") }));
        }
    };

    let default_jobs = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let jobs = args.jobs.unwrap_or(default_jobs).max(1).min(runs.len());
    let chunk_size = runs.len().div_ceil(jobs);

    let mut results: Vec<RunResult> = std::thread::scope(|scope| -> Result<Vec<RunResult>, String> {
        let handles: Vec<_> = runs
            .chunks(chunk_size)
            .map(|slice| {
                let mir_ref = &mir;
                let contract_ref = external_contract.as_ref();
                let contract_toml_ref = external_contract_toml.as_deref();
                let cand = args.candidate_path;
                scope.spawn(move || {
                    slice
                        .iter()
                        .map(|(id, bytes)| {
                            evaluate_one_run(mir_ref, id, bytes, contract_ref, contract_toml_ref, cand)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut flat = Vec::with_capacity(runs.len());
        for h in handles {
            let mut part = h
                .join()
                .map_err(|_| "worker thread panicked during history replay".to_owned())?;
            flat.append(&mut part);
        }
        Ok(flat)
    })?;
    results.sort_by(|a, b| a.run_id.cmp(&b.run_id));

    let mut passed_runs = 0usize;
    let mut failed_runs = 0usize;
    let mut diff_runs = 0usize;
    let mut inconclusive_runs = 0usize;
    let mut groups: BTreeMap<String, CauseGroup> = BTreeMap::new();
    for r in results {
        match r.verdict.as_str() {
            "pass" => {
                passed_runs += 1;
                continue;
            }
            "fail" => failed_runs += 1,
            "diff_for_review" => diff_runs += 1,
            _ => inconclusive_runs += 1,
        }
        let g = groups.entry(r.cause_key).or_insert_with(|| CauseGroup {
            verdict: r.verdict.clone(),
            error_code: r.error_code.clone(),
            effect: r.effect.clone(),
            site: r.site.clone(),
            count: 0,
            sample_runs: Vec::new(),
            sample_expected: r.expected.clone(),
            sample_actual: r.actual.clone(),
            sample_detail: r.detail.clone(),
        });
        g.count += 1;
        if g.sample_runs.len() < SAMPLE_LIMIT {
            g.sample_runs.push(r.run_id);
        }
        if r.max_opens_exceeded && g.sample_detail.is_empty() {
            g.sample_detail = r.detail;
        }
        let _ = r.exit_code;
    }

    let mut wanted_groups = 0usize;
    let mut unwanted_fail_groups = 0usize;
    let mut unwanted_diff_groups = 0usize;
    let mut missing_evidence_groups = 0usize;
    let mut group_json = Vec::with_capacity(groups.len());

    for (key, g) in &groups {
        let (disposition, reason) = if g.verdict == "inconclusive" {
            missing_evidence_groups += 1;
            ("missing_evidence", policy.unwanted.get(key).map(String::as_str))
        } else if let Some(r) = policy.wanted.get(key) {
            wanted_groups += 1;
            ("wanted", Some(r.as_str()))
        } else {
            if g.verdict == "fail" {
                unwanted_fail_groups += 1;
            } else {
                unwanted_diff_groups += 1;
            }
            ("unwanted", policy.unwanted.get(key).map(String::as_str))
        };
        group_json.push(Json::obj([
            ("cause_key", Json::s(key)),
            ("verdict", Json::s(&g.verdict)),
            ("error_code", Json::s(&g.error_code)),
            ("effect", Json::s(&g.effect)),
            ("site", Json::s(&g.site)),
            ("disposition", Json::s(disposition)),
            ("reason", reason.map_or(Json::Null, Json::s)),
            ("count", Json::Uint(g.count as u64)),
            ("sample_runs", Json::Arr(g.sample_runs.iter().map(Json::s).collect())),
            ("sample_expected", g.sample_expected.clone().unwrap_or(Json::Null)),
            ("sample_actual", g.sample_actual.clone().unwrap_or(Json::Null)),
            ("sample_detail", Json::s(&g.sample_detail)),
        ]));
    }

    let unwanted_groups = unwanted_fail_groups + unwanted_diff_groups;
    let (code, verdict, deploy_allowed) = if unwanted_fail_groups > 0 {
        (EXIT_FAIL, "fail", false)
    } else if unwanted_diff_groups > 0 {
        (EXIT_DIFF_FOR_REVIEW, "diff_for_review", false)
    } else if missing_evidence_groups > 0 {
        (EXIT_INCONCLUSIVE, "inconclusive", false)
    } else if wanted_groups > 0 {
        (EXIT_PASS, "approved_changes", true)
    } else {
        (EXIT_PASS, "pass", true)
    };
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let runs_per_sec = if elapsed_ms > 0.0 {
        (runs.len() as f64) / (elapsed_ms / 1000.0)
    } else {
        0.0
    };
    let out = if args.json {
        Json::obj([
            ("schema_version", Json::Uint(1)),
            ("command", Json::s("prove_history")),
            ("verdict", Json::s(verdict)),
            ("exit_code", Json::Int(i64::from(code))),
            ("deploy_allowed", Json::Bool(deploy_allowed)),
            ("require_approved", Json::Bool(args.require_approved)),
            ("candidate_sha256", Json::s(&candidate_sha256)),
            ("history_blake3", Json::s(&history_blake3)),
            ("policy_sha256", policy_sha256.as_deref().map_or(Json::Null, Json::s)),
            ("jobs", Json::Uint(jobs as u64)),
            ("total_runs", Json::Uint(runs.len() as u64)),
            ("passed_runs", Json::Uint(passed_runs as u64)),
            ("failed_runs", Json::Uint(failed_runs as u64)),
            ("diff_runs", Json::Uint(diff_runs as u64)),
            ("inconclusive_runs", Json::Uint(inconclusive_runs as u64)),
            ("wanted_groups", Json::Uint(wanted_groups as u64)),
            ("unwanted_groups", Json::Uint(unwanted_groups as u64)),
            ("missing_evidence_groups", Json::Uint(missing_evidence_groups as u64)),
            ("elapsed_ms", Json::Float(elapsed_ms)),
            ("runs_per_sec", Json::Float(runs_per_sec)),
            ("groups", Json::Arr(group_json)),
        ])
        .to_compact()
    } else {
        let mut lines = vec![format!(
            "{verdict} (exit {code}, deploy_allowed={deploy_allowed}): {} runs ({passed_runs} pass, {failed_runs} fail, {diff_runs} diff, {inconclusive_runs} inconclusive) across {jobs} workers in {elapsed_ms:.1} ms",
            runs.len()
        )];
        for (key, g) in &groups {
            let disp = if g.verdict == "inconclusive" {
                "missing_evidence"
            } else if policy.wanted.contains_key(key) {
                "wanted"
            } else {
                "unwanted"
            };
            lines.push(format!("  [{disp}] {} x{}: {}", key, g.count, g.sample_detail));
        }
        lines.join("\n")
    };
    Ok((code, out))
}
