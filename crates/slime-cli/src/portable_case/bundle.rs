//! Self-contained, integrity-checked `SLMCASE2` portable bug-case bundles.
//!
//! Packages minimum source files, compiler/ABI/schema/package versions, embedded
//! fixtures, typed inputs, causal trace (`SLMRUN02`), build policy, correctness
//! contract, and explicit resource/handle cost assertions into a single offline
//! artifact. Host paths, external `readonly_digests`, and network dependencies
//! are forbidden.
use crate::portable_case::validate_case_contract;
use slime_replay::mini_json::{self, hex_decode, hex_encode, Json};
use slime_replay::request_proof::{
    minimize_request_archive, preserve_contract_causal_requests, ProofContract,
};
use slime_replay::request_run::RequestArchive;
use slime_replay::slimerun::RunEventKind;
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;

pub(crate) const MAGIC_V2: &[u8; 8] = b"SLMCASE2";
const HEADER_V2: usize = 8 + 4 + 32;
const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_CONTRACT_BYTES: usize = 1024 * 1024;
const MAX_BUNDLE_BYTES: usize = 64 * 1024 * 1024;
const MAX_EMBEDDED_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_REDUCTION_ATTEMPTS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EmbeddedFile {
    pub path: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BuildPolicy {
    pub target: String,
    pub profile: String,
    pub edition: String,
    pub record_runtime: bool,
    pub offline: bool,
    pub allow_network: bool,
    pub exact_mode: bool,
}

impl Default for BuildPolicy {
    fn default() -> Self {
        Self {
            target: "native".into(),
            profile: "dev".into(),
            edition: "2026".into(),
            record_runtime: true,
            offline: true,
            allow_network: false,
            exact_mode: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CostAssertions {
    pub max_opens: Option<u64>,
    pub max_request_allocations: Option<u64>,
    pub max_request_allocated_bytes: Option<u64>,
    pub max_request_peak_live_bytes: Option<u64>,
    pub max_request_new_live_end_bytes: Option<u64>,
    pub max_request_peak_new_live_bytes: Option<u64>,
    pub max_request_http_copy_bytes: Option<u64>,
}

impl CostAssertions {
    pub(crate) fn from_contract(c: &ProofContract, max_opens: Option<u64>) -> Result<Self, String> {
        if max_opens.is_some() && !c.require_handle_cleanup {
            return Err("--max-opens requires a contract with handle cleanup enabled".into());
        }
        Ok(Self {
            max_opens,
            max_request_allocations: c.max_request_allocations,
            max_request_allocated_bytes: c.max_request_allocated_bytes,
            max_request_peak_live_bytes: c.max_request_peak_live_bytes,
            max_request_new_live_end_bytes: c.max_request_new_live_end_bytes,
            max_request_peak_new_live_bytes: c.max_request_peak_new_live_bytes,
            max_request_http_copy_bytes: c.max_request_http_copy_bytes,
        })
    }

    fn to_json(&self) -> Json {
        let opt_u64 = |v: Option<u64>| v.map_or(Json::Null, Json::Uint);
        Json::obj([
            ("max_opens", opt_u64(self.max_opens)),
            ("max_request_allocations", opt_u64(self.max_request_allocations)),
            ("max_request_allocated_bytes", opt_u64(self.max_request_allocated_bytes)),
            ("max_request_peak_live_bytes", opt_u64(self.max_request_peak_live_bytes)),
            ("max_request_new_live_end_bytes", opt_u64(self.max_request_new_live_end_bytes)),
            ("max_request_peak_new_live_bytes", opt_u64(self.max_request_peak_new_live_bytes)),
            ("max_request_http_copy_bytes", opt_u64(self.max_request_http_copy_bytes)),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, String> {
        let opt_u64 = |k: &str| match j.get(k) {
            None | Some(Json::Null) => Ok(None),
            Some(v) => v
                .as_u64()
                .map(Some)
                .ok_or_else(|| format!("bundle assertions.{k} must be unsigned integer or null")),
        };
        Ok(Self {
            max_opens: opt_u64("max_opens")?,
            max_request_allocations: opt_u64("max_request_allocations")?,
            max_request_allocated_bytes: opt_u64("max_request_allocated_bytes")?,
            max_request_peak_live_bytes: opt_u64("max_request_peak_live_bytes")?,
            max_request_new_live_end_bytes: opt_u64("max_request_new_live_end_bytes")?,
            max_request_peak_new_live_bytes: opt_u64("max_request_peak_new_live_bytes")?,
            max_request_http_copy_bytes: opt_u64("max_request_http_copy_bytes")?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReductionStats {
    pub requests_before: usize,
    pub requests_after: usize,
    pub bytes_before: usize,
    pub bytes_after: usize,
    pub attempts: usize,
    pub search_complete: bool,
    pub strategy: String,
}

impl ReductionStats {
    fn to_json(&self) -> Json {
        Json::obj([
            ("requests_before", Json::Uint(self.requests_before as u64)),
            ("requests_after", Json::Uint(self.requests_after as u64)),
            ("bytes_before", Json::Uint(self.bytes_before as u64)),
            ("bytes_after", Json::Uint(self.bytes_after as u64)),
            ("attempts", Json::Uint(self.attempts as u64)),
            ("search_complete", Json::Bool(self.search_complete)),
            ("strategy", Json::s(&self.strategy)),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, String> {
        let req_u = |k: &str| {
            j.get(k)
                .and_then(Json::as_u64)
                .ok_or_else(|| format!("bundle reduction.{k} missing or invalid"))
        };
        Ok(Self {
            requests_before: usize::try_from(req_u("requests_before")?)
                .map_err(|_| "reduction.requests_before overflow")?,
            requests_after: usize::try_from(req_u("requests_after")?)
                .map_err(|_| "reduction.requests_after overflow")?,
            bytes_before: usize::try_from(req_u("bytes_before")?)
                .map_err(|_| "reduction.bytes_before overflow")?,
            bytes_after: usize::try_from(req_u("bytes_after")?)
                .map_err(|_| "reduction.bytes_after overflow")?,
            attempts: usize::try_from(req_u("attempts")?)
                .map_err(|_| "reduction.attempts overflow")?,
            search_complete: j
                .get("search_complete")
                .and_then(Json::as_bool)
                .ok_or("bundle reduction.search_complete missing or invalid")?,
            strategy: j
                .get("strategy")
                .and_then(Json::as_str)
                .ok_or("bundle reduction.strategy missing or invalid")?
                .to_owned(),
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct BundleManifest {
    pub compiler_version: String,
    pub abi_version: String,
    pub schema_id: String,
    pub schema_version: u32,
    pub provider_id: String,
    pub package_sha256: String,
    pub source_sha256: String,
    pub contract_sha256: String,
    pub recording_sha256: String,
    pub build_policy: BuildPolicy,
    pub sources: Vec<EmbeddedFile>,
    pub fixtures: Vec<EmbeddedFile>,
    pub typed_inputs: Vec<Json>,
    pub assertions: CostAssertions,
    pub reduction: Option<ReductionStats>,
}

pub(crate) struct BundleOptions<'a> {
    pub input: &'a str,
    pub expect: &'a str,
    pub output: &'a str,
    pub sources: &'a [String],
    pub fixtures: &'a [String],
    pub max_opens: Option<u64>,
    pub reduce_with: Option<&'a str>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    slime_pkg::encode_hex(&slime_pkg::sha256(bytes))
}

fn has_host_path_prefix(s: &str) -> bool {
    s.starts_with('/')
        || s.starts_with('\\')
        || s.contains("/Users/")
        || s.contains("/home/")
        || (s.len() >= 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':')
}

/// Normalize a caller-provided file path into a safe, portable relative bundle key.
fn portable_rel_path(raw: &str) -> Result<String, String> {
    let p = Path::new(raw);
    let candidate = if p.is_absolute() {
        p.file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| format!("cannot derive portable filename for `{raw}`"))?
            .to_owned()
    } else {
        raw.replace('\\', "/")
    };
    validate_rel_path(&candidate)?;
    Ok(candidate)
}

fn validate_rel_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.len() > 240
        || has_host_path_prefix(path)
        || path.contains('\\')
        || path.chars().any(char::is_control)
    {
        return Err(format!("invalid non-portable bundle path `{path}`"));
    }
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("bundle path `{path}` contains traversal or empty segment"));
        }
    }
    Ok(())
}

fn load_embedded_files(paths: &[String], label: &str) -> Result<Vec<EmbeddedFile>, String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for raw in paths {
        let rel = portable_rel_path(raw)?;
        if !seen.insert(rel.clone()) {
            return Err(format!("duplicate {label} bundle path `{rel}`"));
        }
        let bytes = fs::read(raw).map_err(|e| format!("failed to read {label} `{raw}`: {e}"))?;
        if bytes.len() > MAX_EMBEDDED_FILE_BYTES {
            return Err(format!("{label} `{rel}` exceeds {MAX_EMBEDDED_FILE_BYTES} bytes"));
        }
        out.push(EmbeddedFile {
            sha256: sha256_hex(&bytes),
            path: rel,
            bytes,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn json_type_tag(v: &Json) -> &'static str {
    match v {
        Json::Null => "null",
        Json::Bool(_) => "bool",
        Json::Int(_) => "i64",
        Json::Uint(_) => "u64",
        Json::Float(_) => "f64",
        Json::Str(s) if s == "<REDACTED>" => "redacted",
        Json::Str(_) => "str",
        Json::Arr(_) => "array",
        Json::Obj(_) => "object",
    }
}

fn extract_typed_inputs(archive: &RequestArchive) -> Vec<Json> {
    archive
        .events
        .iter()
        .filter(|ev| ev.kind == RunEventKind::RequestStart)
        .map(|ev| {
            let method = ev.payload.get("method").and_then(Json::as_str);
            let path = ev.payload.get("path").and_then(Json::as_str);
            let parsed;
            let body_obj = match ev.payload.get("body") {
                Some(Json::Str(raw)) => {
                    parsed = mini_json::parse(raw).ok();
                    parsed.as_ref().and_then(Json::as_obj)
                }
                Some(other) => other.as_obj(),
                None => None,
            };
            let fields = body_obj
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| {
                            let tag = json_type_tag(v);
                            Json::obj([("name", Json::s(k)), ("type", Json::s(tag))])
                        })
                        .collect()
                })
                .unwrap_or_default();
            Json::obj([
                ("request_id", Json::s(&ev.request_id)),
                ("method", method.map_or(Json::Null, Json::s)),
                ("path", path.map_or(Json::Null, Json::s)),
                ("fields", Json::Arr(fields)),
            ])
        })
        .collect()
}

fn encode_files_json(files: &[EmbeddedFile], include_bytes: bool) -> Json {
    Json::Arr(
        files
            .iter()
            .map(|f| {
                let mut rows = vec![
                    ("path", Json::s(&f.path)),
                    ("sha256", Json::s(&f.sha256)),
                    ("bytes", Json::Uint(f.bytes.len() as u64)),
                ];
                if include_bytes {
                    rows.push(("content_hex", Json::s(hex_encode(&f.bytes))));
                }
                Json::obj(rows)
            })
            .collect(),
    )
}

fn decode_files_json(raw: Option<&Json>, label: &str) -> Result<Vec<EmbeddedFile>, String> {
    let arr = raw
        .and_then(Json::as_arr)
        .ok_or_else(|| format!("bundle manifest missing `{label}` array"))?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let path = entry
            .get("path")
            .and_then(Json::as_str)
            .ok_or_else(|| format!("bundle {label} entry missing `path`"))?;
        validate_rel_path(path)?;
        if !seen.insert(path.to_owned()) {
            return Err(format!("duplicate {label} path `{path}` in bundle"));
        }
        let want_sha = entry
            .get("sha256")
            .and_then(Json::as_str)
            .ok_or_else(|| format!("bundle {label} `{path}` missing `sha256`"))?;
        let hx = entry
            .get("content_hex")
            .and_then(Json::as_str)
            .ok_or_else(|| format!("bundle {label} `{path}` missing `content_hex`"))?;
        let bytes = hex_decode(hx)
            .map_err(|e| format!("bundle {label} `{path}` invalid hex payload: {e}"))?;
        if bytes.len() > MAX_EMBEDDED_FILE_BYTES {
            return Err(format!("bundle {label} `{path}` exceeds size limit"));
        }
        if let Some(declared_len) = entry.get("bytes").and_then(Json::as_u64) {
            if declared_len != bytes.len() as u64 {
                return Err(format!("bundle {label} `{path}` byte length mismatch"));
            }
        }
        let got_sha = sha256_hex(&bytes);
        if !got_sha.eq_ignore_ascii_case(want_sha) {
            return Err(format!("bundle {label} `{path}` SHA-256 mismatch"));
        }
        out.push(EmbeddedFile {
            path: path.to_owned(),
            sha256: got_sha,
            bytes,
        });
    }
    Ok(out)
}

impl BundleManifest {
    fn to_json(&self) -> Json {
        Json::obj([
            ("format_version", Json::Uint(2)),
            (
                "versions",
                Json::obj([
                    ("compiler_version", Json::s(&self.compiler_version)),
                    ("abi_version", Json::s(&self.abi_version)),
                    ("schema_id", Json::s(&self.schema_id)),
                    ("schema_version", Json::Uint(u64::from(self.schema_version))),
                    ("provider_id", Json::s(&self.provider_id)),
                    ("package_sha256", Json::s(&self.package_sha256)),
                    ("source_sha256", Json::s(&self.source_sha256)),
                ]),
            ),
            ("contract_sha256", Json::s(&self.contract_sha256)),
            ("recording_sha256", Json::s(&self.recording_sha256)),
            (
                "build_policy",
                Json::obj([
                    ("target", Json::s(&self.build_policy.target)),
                    ("profile", Json::s(&self.build_policy.profile)),
                    ("edition", Json::s(&self.build_policy.edition)),
                    ("record_runtime", Json::Bool(self.build_policy.record_runtime)),
                    ("offline", Json::Bool(self.build_policy.offline)),
                    ("allow_network", Json::Bool(self.build_policy.allow_network)),
                    ("exact_mode", Json::Bool(self.build_policy.exact_mode)),
                ]),
            ),
            ("sources", encode_files_json(&self.sources, true)),
            ("fixtures", encode_files_json(&self.fixtures, true)),
            ("typed_inputs", Json::Arr(self.typed_inputs.clone())),
            ("assertions", self.assertions.to_json()),
            (
                "reduction",
                self.reduction.as_ref().map_or(Json::Null, ReductionStats::to_json),
            ),
        ])
    }

    fn from_json(j: &Json) -> Result<Self, String> {
        if j.get("format_version").and_then(Json::as_u64) != Some(2) {
            return Err("unsupported SLMCASE2 manifest format_version".into());
        }
        let ver = j
            .get("versions")
            .ok_or("bundle manifest missing `versions`")?;
        let req_str = |obj: &Json, k: &str| {
            obj.get(k)
                .and_then(Json::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("bundle manifest missing `{k}`"))
        };
        let bp = j
            .get("build_policy")
            .ok_or("bundle manifest missing `build_policy`")?;
        let offline = bp
            .get("offline")
            .and_then(Json::as_bool)
            .ok_or("bundle build_policy missing `offline`")?;
        let allow_network = bp
            .get("allow_network")
            .and_then(Json::as_bool)
            .ok_or("bundle build_policy missing `allow_network`")?;
        if !offline || allow_network {
            return Err("portable cases must require offline=true and allow_network=false".into());
        }
        let build_policy = BuildPolicy {
            target: req_str(bp, "target")?,
            profile: req_str(bp, "profile")?,
            edition: req_str(bp, "edition")?,
            record_runtime: bp
                .get("record_runtime")
                .and_then(Json::as_bool)
                .ok_or("bundle build_policy missing `record_runtime`")?,
            offline,
            allow_network,
            exact_mode: bp
                .get("exact_mode")
                .and_then(Json::as_bool)
                .ok_or("bundle build_policy missing `exact_mode`")?,
        };
        let typed_inputs = j
            .get("typed_inputs")
            .and_then(Json::as_arr)
            .map(<[Json]>::to_vec)
            .ok_or("bundle manifest missing `typed_inputs`")?;
        let assertions = CostAssertions::from_json(
            j.get("assertions")
                .ok_or("bundle manifest missing `assertions`")?,
        )?;
        let reduction = match j.get("reduction") {
            None | Some(Json::Null) => None,
            Some(v) => Some(ReductionStats::from_json(v)?),
        };
        let schema_version = u32::try_from(
            ver.get("schema_version")
                .and_then(Json::as_u64)
                .ok_or("bundle versions missing `schema_version`")?,
        )
        .map_err(|_| "bundle schema_version overflow")?;
        Ok(Self {
            compiler_version: req_str(ver, "compiler_version")?,
            abi_version: req_str(ver, "abi_version")?,
            schema_id: req_str(ver, "schema_id")?,
            schema_version,
            provider_id: req_str(ver, "provider_id")?,
            package_sha256: req_str(ver, "package_sha256")?,
            source_sha256: req_str(ver, "source_sha256")?,
            contract_sha256: req_str(j, "contract_sha256")?,
            recording_sha256: req_str(j, "recording_sha256")?,
            build_policy,
            sources: decode_files_json(j.get("sources"), "sources")?,
            fixtures: decode_files_json(j.get("fixtures"), "fixtures")?,
            typed_inputs,
            assertions,
            reduction,
        })
    }
}

pub(crate) fn is_v2(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC_V2)
}

fn failure_signature(
    archive_label: &str,
    candidate: &str,
    run: &[u8],
    contract_toml: &str,
    max_opens: Option<u64>,
) -> Result<(i32, Vec<Option<Json>>), String> {
    let (code, raw) = crate::v05_cli::request::prove_recording_render(
        archive_label,
        candidate,
        run,
        Some(contract_toml),
        None,
        None,
        true,
    )?;
    let report = mini_json::parse(&raw)?;
    let verdict = report.get("verdict").and_then(Json::as_str);
    let opened = report
        .get("ownership")
        .and_then(|o| {
            if o.get("complete").and_then(Json::as_bool) == Some(true) {
                o.get("opened").and_then(Json::as_u64)
            } else {
                None
            }
        });
    let over_budget = max_opens.zip(opened).is_some_and(|(max, n)| n > max);
    if code != 1 && verdict != Some("fail") && !over_budget {
        return Err("reduction requires a reproducibly failing candidate (assertion or budget)".into());
    }
    Ok((
        if over_budget { 1 } else { code },
        vec![
            report.get("error_code").cloned(),
            report.get("request_id").cloned(),
            report.get("expected").cloned(),
            report.get("actual").cloned(),
            report.get("first_wrong_effect").cloned(),
            report.get("candidate_sha256").cloned(),
            Some(Json::Bool(over_budget)),
        ],
    ))
}

fn reduce_under_predicate(
    original: Vec<u8>,
    archive_label: &str,
    contract_toml: &str,
    contract: &ProofContract,
    candidate: &str,
    max_opens: Option<u64>,
) -> Result<(Vec<u8>, ReductionStats), String> {
    let archive = RequestArchive::decode(&original)?;
    if archive.truncated_tail
        || !archive.header.complete
        || archive.header.dropped_events != 0
        || archive.header.dropped_bytes != 0
        || archive.header.excluded_requests != 0
    {
        return Err("cannot reduce an incomplete recording".into());
    }
    let req_count = |a: &RequestArchive| {
        a.events
            .iter()
            .filter(|ev| ev.kind == RunEventKind::RequestStart)
            .count()
    };
    let before_reqs = req_count(&archive);
    let expected = failure_signature(archive_label, candidate, &original, contract_toml, max_opens)?;

    let mut best_bytes = original.clone();
    let mut best_reqs = before_reqs;
    let mut attempts = 0usize;
    let mut search_complete = true;
    let mut strategy = String::from("none");

    // Step 1: exact causal closure under the contract (only when pruning is permitted).
    if !contract.require_all_requests {
        let causal = preserve_contract_causal_requests(&archive, contract);
        let causal_bytes = causal.encode()?;
        attempts += 1;
        if req_count(&causal) < best_reqs
            && causal_bytes.len() < best_bytes.len()
            && failure_signature(archive_label, candidate, &causal_bytes, contract_toml, max_opens)
                .is_ok_and(|got| got == expected)
        {
            best_reqs = req_count(&causal);
            best_bytes = causal_bytes;
            strategy = String::from("causal_contract");
        }
    }

    // Step 2: delta-debugging under the original failure predicate when the
    // contract explicitly allows pruning (`require_all_requests = false`).
    let can_delta_debug = !contract.require_all_requests;
    if can_delta_debug && best_reqs > 1 && attempts < MAX_REDUCTION_ATTEMPTS {
        let base_arch = RequestArchive::decode(&best_bytes)?;
        let expected_sig_json = Json::Arr(
            expected
                .1
                .iter()
                .map(|o| o.clone().unwrap_or(Json::Null))
                .collect(),
        )
        .to_compact();
        let mut dd_attempts = 0usize;
        let minimized = minimize_request_archive(&base_arch, |trial| {
            if attempts + dd_attempts >= MAX_REDUCTION_ATTEMPTS {
                search_complete = false;
                return None;
            }
            dd_attempts += 1;
            let encoded = trial.encode().ok()?;
            let got = failure_signature(archive_label, candidate, &encoded, contract_toml, max_opens).ok()?;
            let got_sig = Json::Arr(
                got.1.iter().map(|o| o.clone().unwrap_or(Json::Null)).collect(),
            )
            .to_compact();
            (got == expected && got_sig == expected_sig_json).then_some(got_sig)
        });
        attempts += dd_attempts;
        let dd_bytes = minimized.encode()?;
        let dd_reqs = req_count(&minimized);
        if (dd_reqs < best_reqs || dd_bytes.len() < best_bytes.len())
            && failure_signature(archive_label, candidate, &dd_bytes, contract_toml, max_opens)
                .is_ok_and(|got| got == expected)
        {
            best_reqs = dd_reqs;
            best_bytes = dd_bytes;
            strategy = if strategy == "none" {
                "delta_debug".into()
            } else {
                "causal_contract+delta_debug".into()
            };
        }
    }

    if failure_signature(archive_label, candidate, &best_bytes, contract_toml, max_opens)? != expected {
        return Err("the first failure changed during reduction".into());
    }
    let stats = ReductionStats {
        requests_before: before_reqs,
        requests_after: best_reqs,
        bytes_before: original.len(),
        bytes_after: best_bytes.len(),
        attempts,
        search_complete,
        strategy,
    };
    Ok((best_bytes, stats))
}

pub(crate) fn keep_bundle(opts: BundleOptions<'_>) -> Result<i32, String> {
    let raw_run = fs::read(opts.input).map_err(|e| format!("{}: {e}", opts.input))?;
    let contract_toml = fs::read_to_string(opts.expect).map_err(|e| format!("{}: {e}", opts.expect))?;
    validate_case_contract(&raw_run, &contract_toml)?;
    let contract = ProofContract::parse_toml(&contract_toml)?;
    let assertions = CostAssertions::from_contract(&contract, opts.max_opens)?;
    let sources = load_embedded_files(opts.sources, "source")?;
    let fixtures = load_embedded_files(opts.fixtures, "fixture")?;

    let (run, reduction) = if let Some(bad) = opts.reduce_with {
        let (r, stats) = reduce_under_predicate(
            raw_run,
            opts.input,
            &contract_toml,
            &contract,
            bad,
            opts.max_opens,
        )?;
        (r, Some(stats))
    } else {
        (raw_run, None)
    };
    let archive = RequestArchive::decode(&run)?;
    let manifest = BundleManifest {
        compiler_version: archive.header.compiler_version.clone(),
        abi_version: archive.header.abi_version.clone(),
        schema_id: archive.header.schema_id.clone(),
        schema_version: archive.header.schema_version,
        provider_id: archive.header.provider_id.clone(),
        package_sha256: archive.header.package_sha256.clone(),
        source_sha256: archive.header.source_sha256.clone(),
        contract_sha256: sha256_hex(contract_toml.as_bytes()),
        recording_sha256: sha256_hex(&run),
        build_policy: BuildPolicy {
            target: "native".into(),
            profile: archive.header.build_options.clone(),
            edition: "2026".into(),
            record_runtime: true,
            offline: true,
            allow_network: false,
            exact_mode: archive.header.fidelity == "exact",
        },
        sources,
        fixtures,
        typed_inputs: extract_typed_inputs(&archive),
        assertions,
        reduction,
    };
    let encoded = encode_bundle(&manifest, &contract_toml, &run)?;
    let mut file = fs::File::create_new(opts.output).map_err(|e| format!("{}: {e}", opts.output))?;
    file.write_all(&encoded).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    if let Some(stats) = &manifest.reduction {
        println!(
            "Recording {} -> {} requests, {} -> {} bytes",
            stats.requests_before, stats.requests_after, stats.bytes_before, stats.bytes_after
        );
    }
    println!(
        "Retained {} (SLMCASE2, {} sources, {} fixtures, offline-only)",
        opts.output,
        manifest.sources.len(),
        manifest.fixtures.len()
    );
    Ok(0)
}

pub(crate) fn encode_bundle(
    manifest: &BundleManifest,
    contract_toml: &str,
    run: &[u8],
) -> Result<Vec<u8>, String> {
    let manifest_bytes = manifest.to_json().to_compact();
    let contract_bytes = contract_toml.as_bytes();
    if manifest_bytes.len() > MAX_MANIFEST_BYTES {
        return Err("bundle manifest exceeds size limit".into());
    }
    if contract_bytes.len() > MAX_CONTRACT_BYTES {
        return Err("bundle contract exceeds size limit".into());
    }
    let mlen = u32::try_from(manifest_bytes.len())
        .map_err(|_| "manifest length overflow")?
        .to_le_bytes();
    let clen = u32::try_from(contract_bytes.len())
        .map_err(|_| "contract length overflow")?
        .to_le_bytes();
    let total = HEADER_V2
        .checked_add(manifest_bytes.len())
        .and_then(|n| n.checked_add(4))
        .and_then(|n| n.checked_add(contract_bytes.len()))
        .and_then(|n| n.checked_add(run.len()))
        .ok_or("bundle size overflow")?;
    if total > MAX_BUNDLE_BYTES {
        return Err("bundle exceeds maximum size".into());
    }
    let mut hasher = blake3::Hasher::new();
    hasher
        .update(&mlen)
        .update(manifest_bytes.as_bytes())
        .update(&clen)
        .update(contract_bytes)
        .update(run);
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(MAGIC_V2);
    out.extend_from_slice(&mlen);
    out.extend_from_slice(hasher.finalize().as_bytes());
    out.extend_from_slice(manifest_bytes.as_bytes());
    out.extend_from_slice(&clen);
    out.extend_from_slice(contract_bytes);
    out.extend_from_slice(run);
    Ok(out)
}

pub(crate) fn decode_bundle(input: &[u8]) -> Result<(BundleManifest, &str, &[u8]), String> {
    if input.len() < HEADER_V2 || !is_v2(input) || input.len() > MAX_BUNDLE_BYTES {
        return Err("unsupported, oversized, or incomplete SLMCASE2 bundle".into());
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(&input[8..12]).update(&input[HEADER_V2..]);
    if hasher.finalize().as_bytes() != &input[12..HEADER_V2] {
        return Err("case integrity check failed".into());
    }
    let mlen = u32::from_le_bytes(input[8..12].try_into().map_err(|_| "invalid manifest length")?) as usize;
    if mlen > MAX_MANIFEST_BYTES {
        return Err("bundle manifest exceeds size limit".into());
    }
    let (mbytes, rest) = input[HEADER_V2..]
        .split_at_checked(mlen)
        .ok_or("truncated bundle manifest")?;
    if rest.len() < 4 {
        return Err("truncated bundle contract length".into());
    }
    let clen = u32::from_le_bytes(rest[..4].try_into().map_err(|_| "invalid contract length")?) as usize;
    if clen > MAX_CONTRACT_BYTES {
        return Err("bundle contract exceeds size limit".into());
    }
    let (cbytes, run) = rest[4..]
        .split_at_checked(clen)
        .ok_or("truncated bundle contract")?;
    let mtext = std::str::from_utf8(mbytes).map_err(|e| format!("invalid manifest UTF-8: {e}"))?;
    let manifest_json = mini_json::parse(mtext)?;
    let manifest = BundleManifest::from_json(&manifest_json)?;
    let contract = std::str::from_utf8(cbytes).map_err(|e| format!("invalid contract UTF-8: {e}"))?;
    validate_case_contract(run, contract)?;
    let parsed_contract = ProofContract::parse_toml(contract)?;
    let expected_assertions =
        CostAssertions::from_contract(&parsed_contract, manifest.assertions.max_opens)?;
    if expected_assertions != manifest.assertions {
        return Err("bundle manifest assertions disagree with embedded contract".into());
    }
    if !sha256_hex(contract.as_bytes()).eq_ignore_ascii_case(&manifest.contract_sha256) {
        return Err("bundle contract SHA-256 mismatch".into());
    }
    if !sha256_hex(run).eq_ignore_ascii_case(&manifest.recording_sha256) {
        return Err("bundle recording SHA-256 mismatch".into());
    }
    let archive = RequestArchive::decode(run)?;
    if manifest.schema_id != archive.header.schema_id
        || manifest.schema_version != archive.header.schema_version
        || manifest.compiler_version != archive.header.compiler_version
        || manifest.abi_version != archive.header.abi_version
    {
        return Err("bundle manifest version/schema disagrees with embedded recording".into());
    }
    Ok((manifest, contract, run))
}

pub(crate) fn inspect_v2_json(
    input: &[u8],
    manifest: &BundleManifest,
    contract: &str,
    run: &[u8],
    archive: &RequestArchive,
) -> String {
    let report = archive.reconcile();
    let timeline = archive
        .events
        .iter()
        .map(|event| {
            Json::obj([
                ("sequence", Json::Uint(event.seq)),
                ("request_id", Json::s(&event.request_id)),
                ("kind", Json::s(event.kind.as_str())),
                (
                    "span",
                    event.span.as_ref().map_or(Json::Null, |site| site.to_json()),
                ),
            ])
        })
        .collect();
    Json::obj([
        ("format", Json::s("SLMCASE2")),
        ("case_sha256", Json::s(sha256_hex(input))),
        ("reconciled", Json::Bool(report.complete)),
        ("gap_count", Json::Uint(report.gaps.len() as u64)),
        (
            "ambiguous_transaction_ownership",
            Json::Bool(report.gaps.iter().any(|g| g == "missing_input:transaction_ownership")),
        ),
        ("recording_sha256", Json::s(sha256_hex(run))),
        ("contract_sha256", Json::s(sha256_hex(contract.as_bytes()))),
        ("compiler", Json::s(&archive.header.compiler_version)),
        ("recorded_abi", Json::s(&archive.header.abi_version)),
        ("source_sha256", Json::s(&archive.header.source_sha256)),
        ("package_sha256", Json::s(&manifest.package_sha256)),
        ("provider", Json::s(&archive.header.provider_id)),
        ("schema", Json::s(&archive.header.schema_id)),
        ("schema_version", Json::Uint(u64::from(archive.header.schema_version))),
        ("dropped_events", Json::Uint(archive.header.dropped_events)),
        ("dropped_bytes", Json::Uint(archive.header.dropped_bytes)),
        ("excluded_requests", Json::Uint(archive.header.excluded_requests)),
        (
            "complete",
            Json::Bool(
                archive.header.complete
                    && !archive.truncated_tail
                    && archive.header.dropped_events == 0
                    && archive.header.dropped_bytes == 0
                    && archive.header.excluded_requests == 0,
            ),
        ),
        ("truncated", Json::Bool(archive.truncated_tail)),
        (
            "build_policy",
            Json::obj([
                ("target", Json::s(&manifest.build_policy.target)),
                ("profile", Json::s(&manifest.build_policy.profile)),
                ("edition", Json::s(&manifest.build_policy.edition)),
                ("record_runtime", Json::Bool(manifest.build_policy.record_runtime)),
                ("offline", Json::Bool(manifest.build_policy.offline)),
                ("allow_network", Json::Bool(manifest.build_policy.allow_network)),
                ("exact_mode", Json::Bool(manifest.build_policy.exact_mode)),
            ]),
        ),
        ("sources", encode_files_json(&manifest.sources, false)),
        ("fixtures", encode_files_json(&manifest.fixtures, false)),
        ("typed_inputs", Json::Arr(manifest.typed_inputs.clone())),
        ("assertions", manifest.assertions.to_json()),
        (
            "reduction",
            manifest.reduction.as_ref().map_or(Json::Null, ReductionStats::to_json),
        ),
        ("timeline", Json::Arr(timeline)),
    ])
    .to_compact()
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_replay::{RecordMode, RecordPolicy, RequestHeader, RequestRecorder};

    #[test]
    fn decode_bundle_rejects_assertion_contract_drift() -> Result<(), String> {
        let header = RequestHeader {
            schema_id: "s".into(),
            schema_version: 1,
            complete: true,
            ..RequestHeader::default()
        };
        let policy = RecordPolicy {
            mode: RecordMode::All,
            ..RecordPolicy::default()
        };
        let rec = RequestRecorder::new(policy, header).ok_or("recorder")?;
        let run = rec.finish().encode()?;
        let contract = "[contract]\ncontract_version = 1\nschema_id = \"s\"\nschema_version = 1\nrequire_handle_cleanup = false\n";
        let base_manifest = BundleManifest {
            compiler_version: env!("CARGO_PKG_VERSION").into(),
            abi_version: "0.0.7-v1".into(),
            schema_id: "s".into(),
            schema_version: 1,
            provider_id: "memory_sqlite_v1".into(),
            package_sha256: String::new(),
            source_sha256: String::new(),
            contract_sha256: sha256_hex(contract.as_bytes()),
            recording_sha256: sha256_hex(&run),
            build_policy: BuildPolicy::default(),
            sources: Vec::new(),
            fixtures: Vec::new(),
            typed_inputs: Vec::new(),
            assertions: CostAssertions {
                max_opens: Some(30),
                max_request_allocations: None,
                max_request_allocated_bytes: None,
                max_request_peak_live_bytes: None,
                max_request_new_live_end_bytes: None,
                max_request_peak_new_live_bytes: None,
                max_request_http_copy_bytes: None,
            },
            reduction: None,
        };
        let bad_opens = encode_bundle(&base_manifest, contract, &run)?;
        assert!(decode_bundle(&bad_opens).is_err());

        let mut drift = base_manifest;
        drift.assertions.max_opens = None;
        drift.assertions.max_request_allocations = Some(1);
        let bad_alloc = encode_bundle(&drift, contract, &run)?;
        assert!(decode_bundle(&bad_alloc).is_err());
        Ok(())
    }
}
