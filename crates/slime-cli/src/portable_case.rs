//! A case binds a request recording to its reviewed contract. Candidates stay external.
use slime_replay::{request_proof::ProofContract, request_run::RequestArchive};
use std::{fs, io::Write};

const MAGIC: &[u8; 8] = b"SLMCASE1";
const HEADER: usize = 8 + 4 + 32;

pub(crate) fn validate_case_contract(run: &[u8], contract: &str) -> Result<(), String> {
    let archive = RequestArchive::decode(run)?;
    let policy = ProofContract::parse_toml(contract)?;
    if !policy.readonly_digests.is_empty() {
        return Err("portable cases cannot depend on external read-only files".into());
    }
    if policy.schema_id.as_deref() != Some(&archive.header.schema_id)
        || policy.schema_version != Some(archive.header.schema_version)
    {
        return Err("case requires matching explicit schema ID and version".into());
    }
    Ok(())
}

pub(crate) fn is_slimecase(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC) || bundle::is_v2(bytes)
}

pub fn keep(
    input: &str,
    expect: &str,
    output: &str,
    reduce_with: Option<&str>,
) -> Result<i32, String> {
    let run = fs::read(input).map_err(|e| e.to_string())?;
    let contract = fs::read_to_string(expect).map_err(|e| e.to_string())?;
    validate_case_contract(&run, &contract)?;
    let run = if let Some(bad) = reduce_with {
        reduce(run, input, &contract, bad)?
    } else {
        run
    };
    let length = u32::try_from(contract.len())
        .map_err(|_| "contract too large")?
        .to_le_bytes();
    let mut hash = blake3::Hasher::new();
    hash.update(&length)
        .update(contract.as_bytes())
        .update(&run);
    let mut file = fs::File::create_new(output).map_err(|e| format!("{output}: {e}"))?;
    for part in [
        MAGIC.as_slice(),
        &length,
        hash.finalize().as_bytes(),
        contract.as_bytes(),
        &run,
    ] {
        file.write_all(part).map_err(|e| e.to_string())?;
    }
    file.sync_all().map_err(|e| e.to_string())?;
    println!("Retained {output} (includes recorded inputs, review before sharing)");
    Ok(0)
}

pub fn decode(input: &[u8]) -> Result<(&[u8], &str), String> {
    let (run, contract, _) = decode_any(input)?;
    Ok((run, contract))
}

pub(crate) fn decode_any(input: &[u8]) -> Result<(&[u8], &str, Option<u64>), String> {
    if bundle::is_v2(input) {
        let (manifest, contract, run) = bundle::decode_bundle(input)?;
        return Ok((run, contract, manifest.assertions.max_opens));
    }
    if input.len() < HEADER || !input.starts_with(MAGIC) {
        return Err("unsupported or incomplete .slimecase".into());
    }
    let mut hash = blake3::Hasher::new();
    hash.update(&input[8..12]).update(&input[HEADER..]);
    if hash.finalize().as_bytes() != &input[12..HEADER] {
        return Err("case integrity check failed".into());
    }
    let size = u32::from_le_bytes(input[8..12].try_into().map_err(|_| "invalid case length")?);
    let (text, run) = input[HEADER..]
        .split_at_checked(size as usize)
        .ok_or("truncated case")?;
    let contract = std::str::from_utf8(text).map_err(|e| e.to_string())?;
    validate_case_contract(run, contract)?;
    Ok((run, contract, None))
}

/// Inspect the event order without executing a candidate or printing bodies.
pub fn inspect(path: &str, json: bool) -> Result<i32, String> {
    let input = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if device_case::is_device_replay(&input) {
        return device_case::inspect_device_replay(&input, json);
    }
    if bundle::is_v2(&input) {
        let (manifest, policy, run) = bundle::decode_bundle(&input)?;
        let archive = RequestArchive::decode(run)?;
        if json {
            println!("{}", bundle::inspect_v2_json(&input, &manifest, policy, run, &archive));
            return Ok(0);
        }
        return inspect_request(&input, run, Some(policy), false);
    }
    let (run, policy) = decode(&input)?;
    inspect_request(&input, run, Some(policy), json)
}

pub(crate) fn inspect_request(
    input: &[u8],
    run: &[u8],
    policy: Option<&str>,
    json: bool,
) -> Result<i32, String> {
    let archive = RequestArchive::decode(run)?;
    let digest = |bytes: &[u8]| slime_pkg::encode_hex(&slime_pkg::sha256(bytes));
    if json {
        println!("{}", inspection(input, run, policy, &archive));
    } else {
        println!(
            "{}  {} events  SHA-256 {}",
            if bundle::is_v2(input) {
                "SLMCASE2"
            } else if policy.is_some() {
                "SLMCASE1"
            } else {
                "SLMRUN02"
            },
            archive.events.len(),
            digest(input)
        );
        if archive.truncated_tail {
            println!("Recording ends with an incomplete event");
        }
        let report = archive.reconcile();
        if !report.complete {
            println!("Incomplete evidence ({} gaps)", report.gaps.len());
        }
        if report
            .gaps
            .iter()
            .any(|g| g == "missing_input:transaction_ownership")
        {
            println!("Overlapping requests have shared database events with no verified owner");
        }
        for event in archive.events {
            println!(
                "{:>6}  {:<22}  {:?}",
                event.seq,
                event.kind.as_str(),
                event.request_id
            );
        }
    }
    Ok(0)
}

// Reduction is opt-in because this runs a caller-provided program. Never
// infer safety from the final state or from matching exit codes alone.
fn reduce(original: Vec<u8>, input: &str, text: &str, candidate: &str) -> Result<Vec<u8>, String> {
    use slime_replay::{
        mini_json,
        request_proof::{minimize_request_archive, preserve_contract_causal_requests},
        slimerun::RunEventKind,
    };
    let archive = RequestArchive::decode(&original)?;
    if archive.truncated_tail
        || !archive.header.complete
        || archive.header.dropped_events != 0
        || archive.header.dropped_bytes != 0
        || archive.header.excluded_requests != 0
    {
        return Err("cannot reduce an incomplete recording".into());
    }
    let contract = ProofContract::parse_toml(text)?;
    let signature = |run: &[u8]| -> Result<_, String> {
        let (code, raw) = crate::v05_cli::request::prove_recording_render(
            input,
            candidate,
            run,
            Some(text),
            None,
            None,
            true,
        )?;
        let report = mini_json::parse(&raw)?;
        if code != 1 || report.get("verdict").and_then(mini_json::Json::as_str) != Some("fail") {
            return Err("reduction requires a reproducibly failing candidate".into());
        }
        Ok([
            "error_code",
            "request_id",
            "expected",
            "actual",
            "first_wrong_effect",
            "candidate_sha256",
        ]
        .map(|key| report.get(key).cloned()))
    };
    let expected = signature(&original)?;
    let count = |a: &RequestArchive| {
        a.events
            .iter()
            .filter(|ev| ev.kind == RunEventKind::RequestStart)
            .count()
    };
    let before = count(&archive);
    let (mut result, mut after) = if !contract.require_all_requests {
        let reduced = preserve_contract_causal_requests(&archive, &contract);
        let encoded = reduced.encode()?;
        if count(&reduced) < before
            && encoded.len() < original.len()
            && signature(&encoded).is_ok_and(|got| got == expected)
        {
            (encoded, count(&reduced))
        } else {
            (original.clone(), before)
        }
    } else {
        (original.clone(), before)
    };
    if !contract.require_all_requests && after > 1 {
        let cur = RequestArchive::decode(&result)?;
        let key = "match".to_owned();
        let dd = minimize_request_archive(&cur, |trial| {
            let bytes = trial.encode().ok()?;
            (signature(&bytes).ok()? == expected).then(|| key.clone())
        });
        let dd_bytes = dd.encode()?;
        let dd_count = count(&dd);
        if (dd_count < after || dd_bytes.len() < result.len())
            && signature(&dd_bytes).is_ok_and(|got| got == expected)
        {
            result = dd_bytes;
            after = dd_count;
        }
    }
    if signature(&result)? != expected {
        return Err("the first failure changed during reduction".into());
    }
    println!(
        "Recording {before} -> {after} requests, {} -> {} bytes",
        original.len(),
        result.len()
    );
    Ok(result)
}

pub fn inspect_json(path: &str) -> Result<String, String> {
    let input = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if device_case::is_device_replay(&input) {
        return device_case::inspect_device_replay_json(&input);
    }
    if bundle::is_v2(&input) {
        let (manifest, contract, run) = bundle::decode_bundle(&input)?;
        let archive = RequestArchive::decode(run)?;
        return Ok(bundle::inspect_v2_json(&input, &manifest, contract, run, &archive));
    }
    let (run, policy) = if !path.ends_with(".slimecase") && RequestArchive::is_slimerun02(&input) {
        (input.as_slice(), None)
    } else {
        let (run, contract) = decode(&input)?;
        (run, Some(contract))
    };
    let archive = RequestArchive::decode(run)?;
    Ok(inspection(&input, run, policy, &archive))
}
fn inspection(input: &[u8], run: &[u8], policy: Option<&str>, archive: &RequestArchive) -> String {
    use slime_replay::mini_json::Json;
    let digest = |bytes: &[u8]| slime_pkg::encode_hex(&slime_pkg::sha256(bytes));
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
                    event
                        .span
                        .as_ref()
                        .map_or(Json::Null, |site| site.to_json()),
                ),
            ])
        })
        .collect();
    Json::obj([
        (
            "format",
            Json::s(if policy.is_some() {
                "SLMCASE1"
            } else {
                "SLMRUN02"
            }),
        ),
        (
            "case_sha256",
            policy.map_or(Json::Null, |_| Json::s(digest(input))),
        ),
        ("reconciled", Json::Bool(report.complete)),
        ("gap_count", Json::Uint(report.gaps.len() as u64)),
        (
            "ambiguous_transaction_ownership",
            Json::Bool(
                report
                    .gaps
                    .iter()
                    .any(|g| g == "missing_input:transaction_ownership"),
            ),
        ),
        ("recording_sha256", Json::s(digest(run))),
        (
            "contract_sha256",
            policy.map_or(Json::Null, |text| Json::s(digest(text.as_bytes()))),
        ),
        ("compiler", Json::s(&archive.header.compiler_version)),
        ("recorded_abi", Json::s(&archive.header.abi_version)),
        ("source_sha256", Json::s(&archive.header.source_sha256)),
        ("provider", Json::s(&archive.header.provider_id)),
        ("dropped_events", Json::Uint(archive.header.dropped_events)),
        (
            "complete",
            Json::Bool(
                archive.header.complete
                    && !archive.truncated_tail
                    && archive.header.dropped_events == 0,
            ),
        ),
        ("schema", Json::s(&archive.header.schema_id)),
        ("truncated", Json::Bool(archive.truncated_tail)),
        ("timeline", Json::Arr(timeline)),
    ])
    .to_compact()
}
pub(crate) mod bundle;
pub(crate) mod device_case;
pub(crate) mod replay_batch;
pub(crate) mod source;
