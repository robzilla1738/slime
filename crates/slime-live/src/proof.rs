//! Bounded `SLMRUN02` recording buffer and fail-closed offline replay proof gate (`T04`).

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};

use slime_replay::mini_json::Json;
use slime_replay::policy::{CaptureTier, RecordMode, RecordPolicy};
use slime_replay::request_proof::{judge_request_proof, ProofContract, EXIT_PASS};
use slime_replay::request_run::{
    RequestArchive, RequestHeader, RequestRecorder, StagedWrite, TablePrestate,
};
use slime_replay::slimerun::RunEventKind;

use crate::error::LiveError;
use crate::version::{panic_payload_string, LiveProgram, LiveRequest, LiveResponse, RecordedCase};

/// Summary returned when a candidate passes offline replay verification across all recordings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofSummary {
    /// Total `SLMRUN02` archives verified with `EXIT_PASS`.
    pub archives_proved: usize,
    /// Total distinct requests covered across all verified archives.
    pub requests_covered: usize,
}

/// Bounded FIFO buffer of recent `SLMRUN02` recordings used to gate live updates.
pub struct RecordingBuffer {
    max_archives: usize,
    max_bytes: usize,
    used_bytes: usize,
    ring: VecDeque<(RecordedCase, usize)>,
}

impl RecordingBuffer {
    /// Creates a new bounded recording buffer.
    pub fn new(max_archives: usize, max_bytes: usize) -> Self {
        Self {
            max_archives,
            max_bytes,
            used_bytes: 0,
            ring: VecDeque::new(),
        }
    }

    /// Returns the number of retained archives.
    pub fn len(&self) -> usize {
        self.ring.len()
    }

    /// Returns `true` when no archives are retained.
    pub fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }

    /// Appends a recording, evicting oldest entries to remain strictly within caps.
    ///
    /// Measures the exact encoded `SLMRUN02` byte size (header + frames). Returns `false`
    /// if the archive cannot be encoded, exceeds `max_bytes`, or `max_archives == 0`.
    pub fn push(&mut self, case: RecordedCase) -> bool {
        if self.max_archives == 0 {
            return false;
        }
        let Ok(encoded) = case.archive.encode() else {
            return false;
        };
        let exact_bytes = encoded.len();
        if exact_bytes > self.max_bytes {
            return false;
        }
        while self.ring.len() >= self.max_archives
            || self.used_bytes.saturating_add(exact_bytes) > self.max_bytes
        {
            if let Some((_, old_bytes)) = self.ring.pop_front() {
                self.used_bytes = self.used_bytes.saturating_sub(old_bytes);
            } else {
                break;
            }
        }
        self.used_bytes = self.used_bytes.saturating_add(exact_bytes);
        self.ring.push_back((case, exact_bytes));
        true
    }

    /// Clones the currently retained recordings in oldest-to-newest order.
    pub fn snapshot_cases(&self) -> Vec<RecordedCase> {
        self.ring.iter().map(|(c, _)| c.clone()).collect()
    }
}

/// Records a single live request/response exchange into a `SLMRUN02` [`RecordedCase`]
/// using `slime_replay::RequestRecorder` (honoring mandatory secret redaction).
pub fn record_live_exchange(
    schema_id: &str,
    schema_version: u32,
    handler_fn: &str,
    prestate: Vec<TablePrestate>,
    req: &LiveRequest,
    resp: &LiveResponse,
) -> Result<RecordedCase, LiveError> {
    let policy = RecordPolicy {
        mode: RecordMode::All,
        tier: CaptureTier::Complete,
        capture_unrelated: true,
        ..RecordPolicy::default()
    };
    let header = RequestHeader {
        schema_id: schema_id.to_owned(),
        schema_version,
        handler_fn: handler_fn.to_owned(),
        complete: true,
        ..RequestHeader::default()
    };
    let Some(mut rec) = RequestRecorder::new(policy, header) else {
        return Err(LiveError::SnapshotFailed(
            "failed to initialize SLMRUN02 RequestRecorder".to_owned(),
        ));
    };

    if !prestate.is_empty() {
        let tables_json = Json::Arr(prestate.iter().map(TablePrestate::to_json).collect());
        rec.push_event(
            RunEventKind::TxPrestate,
            0,
            &req.request_id,
            None,
            Some(req.deadline_ns),
            None,
            Vec::new(),
            Json::obj([("tables", tables_json)]),
        );
    }

    let raw = format!(
        "{} {} HTTP/1.1\r\n\r\n{}",
        req.method, req.path, req.payload
    );
    let body_json = req.payload_json();
    rec.record_request_start(
        &req.request_id,
        1,
        &req.method,
        &req.path,
        raw.as_bytes(),
        body_json.as_ref(),
        req.deadline_ns,
    );

    if !resp.writes.is_empty() {
        let writes_json = Json::Arr(resp.writes.iter().map(StagedWrite::to_json).collect());
        rec.push_event(
            RunEventKind::TxCommitIntent,
            0,
            &req.request_id,
            None,
            Some(req.deadline_ns),
            resp.span.clone(),
            resp.callers.clone(),
            Json::obj([("writes", writes_json)]),
        );
        let outcome = if resp.committed {
            "committed"
        } else {
            "rolled_back"
        };
        rec.push_event(
            RunEventKind::TxOutcome,
            0,
            &req.request_id,
            None,
            Some(req.deadline_ns),
            resp.span.clone(),
            resp.callers.clone(),
            Json::obj([("outcome", Json::s(outcome))]),
        );
    }

    rec.push_event(
        RunEventKind::ResponseSent,
        0,
        &req.request_id,
        None,
        Some(req.deadline_ns),
        resp.span.clone(),
        resp.callers.clone(),
        Json::obj([
            ("status", Json::Int(resp.status)),
            ("body", Json::s(&resp.body)),
        ]),
    );

    let archive = rec.finish();
    Ok(RecordedCase {
        name: format!("live:{}", req.request_id),
        archive,
        contract: None,
    })
}

/// Proves `candidate` offline against every archive in `recordings` via
/// `slime_replay::judge_request_proof`.
///
/// Fails closed on insufficient recordings, corrupt/truncated `SLMRUN02` bytes,
/// panics, live I/O attempts, or any exit code other than `EXIT_PASS` (`0`).
pub fn prove_candidate_against_recordings(
    candidate: &dyn LiveProgram,
    recordings: &[RecordedCase],
    extra_contract: Option<&ProofContract>,
    min_recordings: usize,
) -> Result<ProofSummary, LiveError> {
    if recordings.len() < min_recordings {
        return Err(LiveError::MissingRecordings {
            required_min: min_recordings,
            found: recordings.len(),
        });
    }

    let mut total_reqs = 0usize;
    for case in recordings {
        // Check caller-supplied in-memory archive completeness BEFORE round-tripping,
        // because `RequestArchive::encode` only serializes complete frames and does not
        // persist an in-memory `truncated_tail = true` flag.
        let mem_rec = case.archive.reconcile();
        if !mem_rec.complete {
            return Err(LiveError::ReplayProofFailed {
                archive: case.name.clone(),
                verdict: "inconclusive".to_owned(),
                error_code: "E_INCONCLUSIVE_TRUNCATED".to_owned(),
                exit_code: slime_replay::EXIT_INCONCLUSIVE,
                detail: format!("incomplete recording: {}", mem_rec.gaps.join(", ")),
            });
        }
        // Verify canonical SLMRUN02 encode/decode integrity before trusting the archive.
        let encoded = case.archive.encode().map_err(|e| LiveError::ReplayProofFailed {
            archive: case.name.clone(),
            verdict: "inconclusive".to_owned(),
            error_code: "E_INCONCLUSIVE_CORRUPT_ARCHIVE".to_owned(),
            exit_code: slime_replay::EXIT_INCONCLUSIVE,
            detail: format!("archive encode failed: {e}"),
        })?;
        let decoded =
            RequestArchive::decode(&encoded).map_err(|e| LiveError::ReplayProofFailed {
                archive: case.name.clone(),
                verdict: "inconclusive".to_owned(),
                error_code: "E_INCONCLUSIVE_CORRUPT_ARCHIVE".to_owned(),
                exit_code: slime_replay::EXIT_INCONCLUSIVE,
                detail: format!("archive decode failed: {e}"),
            })?;

        let rec = decoded.reconcile();
        if !rec.complete {
            return Err(LiveError::ReplayProofFailed {
                archive: case.name.clone(),
                verdict: "inconclusive".to_owned(),
                error_code: "E_INCONCLUSIVE_TRUNCATED".to_owned(),
                exit_code: slime_replay::EXIT_INCONCLUSIVE,
                detail: format!("incomplete recording: {}", rec.gaps.join(", ")),
            });
        }
        if rec.per_request.is_empty() {
            return Err(LiveError::ReplayProofFailed {
                archive: case.name.clone(),
                verdict: "inconclusive".to_owned(),
                error_code: "E_INCONCLUSIVE_EMPTY_ARCHIVE".to_owned(),
                exit_code: slime_replay::EXIT_INCONCLUSIVE,
                detail: "recording contains zero requests and cannot prove candidate behavior"
                    .to_owned(),
            });
        }
        let replied: std::collections::BTreeSet<&str> = decoded
            .events
            .iter()
            .filter(|e| e.kind == RunEventKind::ResponseSent)
            .map(|e| e.request_id.as_str())
            .collect();
        if let Some(missing_rid) = rec
            .per_request
            .keys()
            .find(|rid| !replied.contains(rid.as_str()))
        {
            return Err(LiveError::ReplayProofFailed {
                archive: case.name.clone(),
                verdict: "inconclusive".to_owned(),
                error_code: "E_INCONCLUSIVE_MISSING_REPLY".to_owned(),
                exit_code: slime_replay::EXIT_INCONCLUSIVE,
                detail: format!("request `{missing_rid}` lacks recorded ResponseSent oracle"),
            });
        }

        // Strip expected oracle events (`ResponseSent`, `TxCommitIntent`, `TxOutcome`)
        // before invoking the candidate so expected outputs can never leak back into replay.
        let mut candidate_input = decoded.clone();
        candidate_input.events.retain(|e| {
            !matches!(
                e.kind,
                RunEventKind::ResponseSent
                    | RunEventKind::TxCommitIntent
                    | RunEventKind::TxOutcome
            )
        });

        let cand_run = match catch_unwind(AssertUnwindSafe(|| {
            candidate.prove_recording(&candidate_input)
        })) {
            Ok(Ok(run)) => run,
            Ok(Err(e)) => {
                return Err(LiveError::ReplayProofFailed {
                    archive: case.name.clone(),
                    verdict: "fail".to_owned(),
                    error_code: "E_REPLAY_CANDIDATE_ERROR".to_owned(),
                    exit_code: slime_replay::EXIT_FAIL,
                    detail: e,
                });
            }
            Err(p) => {
                return Err(LiveError::ReplayProofFailed {
                    archive: case.name.clone(),
                    verdict: "fail".to_owned(),
                    error_code: "E_REPLAY_CANDIDATE_PANIC".to_owned(),
                    exit_code: slime_replay::EXIT_FAIL,
                    detail: format!("candidate panicked during replay: {}", panic_payload_string(p)),
                });
            }
        };

        let contract = case.contract.as_ref().or(extra_contract);
        let report = judge_request_proof(&decoded, &case.name, &cand_run, contract);
        if report.exit_code != EXIT_PASS {
            return Err(LiveError::ReplayProofFailed {
                archive: case.name.clone(),
                verdict: report.verdict,
                error_code: report.error_code,
                exit_code: report.exit_code,
                detail: report.detail,
            });
        }
        // If both a per-case contract and a plan-level contract exist, verify both!
        if case.contract.is_some() {
            if let Some(plan_contract) = extra_contract {
                let extra_report =
                    judge_request_proof(&decoded, &case.name, &cand_run, Some(plan_contract));
                if extra_report.exit_code != EXIT_PASS {
                    return Err(LiveError::ReplayProofFailed {
                        archive: case.name.clone(),
                        verdict: extra_report.verdict,
                        error_code: extra_report.error_code,
                        exit_code: extra_report.exit_code,
                        detail: extra_report.detail,
                    });
                }
            }
        }
        total_reqs += rec.per_request.len();
    }

    Ok(ProofSummary {
        archives_proved: recordings.len(),
        requests_covered: total_reqs,
    })
}
