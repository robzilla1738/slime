//! Show where the candidate finished a transaction and executed DML.
//! This is diagnostic context. Only the independent observer decides correctness.
use super::{DiagnosisReport, Json, RequestArchive, RunEventKind as Kind};

pub(super) fn annotate(report: &mut DiagnosisReport, capture: &RequestArchive) {
    let immediate = report.error_code == "E_DURABLE_MISMATCH"
        && report
            .first_wrong_effect
            .as_ref()
            .and_then(|e| e.get("boundary"))
            .and_then(Json::as_str)
            == Some("after_response");
    if !immediate && report.error_code != "E_CANCELLED_COMMIT" {
        return;
    }
    let Some(id) = report.request_id.as_ref() else {
        return;
    };
    let mut writes = Vec::new();
    let mut omitted = 0;
    let mut outcomes = 0;
    for event in capture.events.iter().filter(|e| e.request_id == *id) {
        if event.kind == Kind::TxOutcome {
            outcomes += 1;
            // Never attribute a multi-transaction request to just its last commit.
            report.span = if outcomes == 1 {
                event.span.clone()
            } else {
                None
            };
        }
        if event.kind != Kind::CapCall
            || event.payload.get("detail").and_then(Json::as_str) != Some("stmt_exec")
        {
            continue;
        }
        let Some(rows) = event
            .payload
            .get("changes")
            .and_then(Json::as_u64)
            .filter(|n| *n > 0)
        else {
            continue;
        };
        let Some(site) = &event.span else {
            omitted += 1;
            continue;
        };
        if writes.len() == 16 {
            omitted += 1;
            continue;
        }
        writes.push(Json::obj([
            ("sequence", Json::Uint(event.seq)),
            ("changed_rows", Json::Uint(rows)),
            ("span", site.to_json()),
        ]));
    }
    if report.span.is_some() || !writes.is_empty() {
        report.extra_fields.insert("candidate_source".into(), Json::obj([
            ("scope", Json::s("Request transaction outcome and prepared writes. Locations do not establish causation.")),
            ("transaction_outcomes", Json::Uint(outcomes)),
            ("writes", Json::Arr(writes)),
            ("omitted_writes", Json::Uint(omitted)),
        ]));
    }
}
