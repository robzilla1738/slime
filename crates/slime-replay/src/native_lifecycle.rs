//! Handle accounting from a candidate's own HTTP and SQLite event stream.
//! The source archive cannot attest to a different executable's cleanup.
use crate::{mini_json::Json, LogicalHandle, RequestArchive, RunEventKind};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub struct Lifecycle {
    pub opened: usize,
    pub closed: usize,
    pub leaked: Vec<String>,
    pub violations: Vec<String>,
}

impl Lifecycle {
    pub fn valid(&self) -> bool {
        self.leaked.is_empty() && self.violations.is_empty()
    }

    pub fn report(&self) -> Json {
        Json::obj([
            ("opened", Json::Uint(self.opened as u64)),
            ("closed", Json::Uint(self.closed as u64)),
            (
                "leaked",
                Json::Arr(self.leaked.iter().map(Json::s).collect()),
            ),
            (
                "violations",
                Json::Arr(self.violations.iter().map(Json::s).collect()),
            ),
            ("complete", Json::Bool(true)),
            ("valid", Json::Bool(self.valid())),
            ("scope", Json::s("NetConn,DbConn,DbStmt,DbTx")),
        ])
    }
}

pub fn inspect(archive: &RequestArchive, expected: &[&str]) -> Result<Lifecycle, String> {
    let reconciliation = archive.reconcile();
    if !reconciliation.complete || !reconciliation.gaps.is_empty() {
        return Err(format!(
            "candidate recording gaps: {:?}",
            reconciliation.gaps
        ));
    }
    let mut requests = Vec::new();
    let mut db_seen = false;
    let mut opened = 0;
    let mut closed = 0;
    let mut violations = Vec::new();
    let mut live = BTreeSet::new();
    let mut generations = BTreeMap::new();
    for event in &archive.events {
        if event.kind == RunEventKind::RequestStart {
            requests.push(event.request_id.as_str());
            let handle = event.handle.ok_or("missing request handle")?;
            if !live.contains(&("NetConn", handle)) {
                return Err(format!(
                    "no open network connection for {}",
                    event.request_id
                ));
            }
        }
        if !matches!(
            event.kind,
            RunEventKind::HandleOpen | RunEventKind::HandleClose
        ) {
            continue;
        }
        let kind = match event.payload.get("handle_kind").and_then(Json::as_str) {
            Some(kind @ ("NetConn" | "DbConn" | "DbStmt" | "DbTx")) => kind,
            _ => return Err("candidate recorder lacks typed handle coverage".into()),
        };
        let handle = event.handle.ok_or("missing lifecycle identity")?;
        if event.kind == RunEventKind::HandleOpen {
            opened += 1;
            db_seen |= kind == "DbConn";
            let last = generations.entry((kind, handle.slot)).or_insert(0);
            if *last >= handle.generation || !live.insert((kind, handle)) {
                violations.push(format!("reused {kind} {} at {}", handle.label(), event.seq));
            }
            *last = (*last).max(handle.generation);
        } else {
            closed += 1;
            if !live.remove(&(kind, handle)) {
                violations.push(format!(
                    "unmatched close {kind} {} at {}",
                    handle.label(),
                    event.seq
                ));
            }
        }
    }
    if !db_seen || requests != expected {
        return Err("candidate lacks matching HTTP and SQLite handle coverage".into());
    }
    let leaked = live
        .into_iter()
        .map(|(kind, handle): (&str, LogicalHandle)| format!("{kind} {}", handle.label()))
        .collect();
    Ok(Lifecycle {
        opened,
        closed,
        leaked,
        violations,
    })
}

/// Verify transaction boundaries for a serial HTTP replay. A confirmed split
/// commit is a failure. An unaccounted write or absent event is an evidence gap.
pub fn check_atomicity(
    capture: &RequestArchive,
    changed: &BTreeSet<String>,
) -> Result<Option<String>, String> {
    let reconciliation = capture.reconcile();
    if !reconciliation.complete || !reconciliation.gaps.is_empty() {
        return Err(format!(
            "incomplete recording for atomicity check: {:?}",
            reconciliation.gaps
        ));
    }
    let mut active = None;
    let mut saw_request = false;
    let mut transactions = BTreeMap::new();
    let mut tx_generations: BTreeMap<u32, u32> = BTreeMap::new();
    let mut committed = BTreeSet::new();
    let mut received = BTreeSet::new();
    for event in &capture.events {
        let rid = &event.request_id;
        match event.kind {
            RunEventKind::RequestStart => {
                if active.replace(rid).is_some() {
                    return Err("concurrent requests lack a serial transaction order".into());
                }
                if !transactions.is_empty() {
                    return Err("startup transaction left open before request".into());
                }
                saw_request = true;
            }
            RunEventKind::ResponseSent => {
                if active.take() != Some(rid) {
                    return Err(format!("unmatched response for {rid}"));
                }
                received.insert(rid.clone());
            }
            RunEventKind::HandleOpen
                if event.payload.get("handle_kind").and_then(Json::as_str) == Some("DbTx") =>
            {
                if let Some(current) = active {
                    if current != rid {
                        return Err(format!("transaction outside request {current}"));
                    }
                } else if saw_request || rid != "native" {
                    return Err(format!("transaction open outside active request for {rid}"));
                }
                let handle = event.handle.ok_or("missing transaction handle")?;
                let last = tx_generations.entry(handle.slot).or_insert(0);
                if *last >= handle.generation || transactions.contains_key(&handle) {
                    return Err(format!("reused transaction handle {}", handle.label()));
                }
                *last = handle.generation;
                transactions.insert(handle, (rid, false));
            }
            RunEventKind::TxCommitIntent | RunEventKind::TxOutcome => {
                if active.is_none() && (saw_request || rid != "native") {
                    return Err(format!("transaction event outside active request for {rid}"));
                }
                let handle = event.handle.ok_or("missing transaction handle")?;
                let (owner, intent) = transactions
                    .get_mut(&handle)
                    .ok_or("missing transaction begin")?;
                if *owner != rid || active.map_or("native", String::as_str) != rid {
                    return Err(format!("unbound transaction for {rid}"));
                }
                if event.kind == RunEventKind::TxCommitIntent {
                    *intent = true;
                    continue;
                }
                match event.payload.get("outcome").and_then(Json::as_str) {
                    Some("committed") if *intent => {
                        if active.is_some() && !committed.insert(rid.clone()) {
                            return Ok(Some(rid.clone()));
                        }
                    }
                    Some("rolled_back") => {}
                    _ => return Err(format!("unconfirmed transaction outcome for {rid}")),
                }
                transactions.remove(&handle);
            }
            _ => {}
        }
    }
    if active.is_some() || !transactions.is_empty() || received.is_empty() {
        return Err("incomplete HTTP or transaction evidence".into());
    }
    if let Some(rid) = changed.difference(&committed).next() {
        return Err(format!(
            "changed database without a recorded commit for {rid}"
        ));
    }
    Ok(None)
}
