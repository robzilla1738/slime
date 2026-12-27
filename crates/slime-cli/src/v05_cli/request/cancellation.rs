//! Single-request, cooperative before-commit barrier. Never infer cancellation
//! from an HTTP status alone or reuse a barrier for a later request.
use super::{Json, RequestArchive, RunEventKind as Kind};
use std::io::{BufRead, BufReader, Write};

#[derive(PartialEq, Eq)]
pub(super) enum Outcome {
    RolledBack,
    Committed,
}

pub(super) fn evidence(archive: &RequestArchive, id: &str) -> Result<Outcome, String> {
    let mut events = archive.events.iter().filter(|e| e.request_id == id);
    let start = events
        .next()
        .filter(|e| e.kind == Kind::RequestStart && e.handle.is_some())
        .ok_or("missing cancellation request")?;
    let mut tx = None;
    let mut eof = false;
    let mut outcome = None;
    let mut replied = false;
    for event in events {
        let field = |key| event.payload.get(key).and_then(Json::as_str);
        match event.kind {
            Kind::HandleOpen if field("handle_kind") == Some("DbTx") && tx.is_none() => {
                tx = event.handle
            }
            Kind::ClientDisconnect
                if !eof
                    && !replied
                    && tx.is_some()
                    && outcome.is_none()
                    && event.handle == start.handle
                    && field("reason") == Some("peer_write_eof") =>
            {
                eof = true
            }
            Kind::TxOutcome if eof && event.handle == tx && outcome.is_none() => {
                outcome = field("outcome")
            }
            Kind::ResponseSent
                if !replied
                    && event.handle == start.handle
                    && matches!(outcome, Some("rolled_back" | "committed"))
                    && event.payload.get("status").and_then(Json::as_i64) == Some(499) =>
            {
                replied = true
            }
            Kind::RequestStart | Kind::ClientDisconnect | Kind::TxOutcome | Kind::ResponseSent => {
                return Err(format!("inconsistent cancellation sequence for {id}"))
            }
            Kind::HandleOpen if field("handle_kind") == Some("DbTx") => {
                return Err("multiple transactions during cancellation".into())
            }
            _ => {}
        }
    }
    if !replied {
        return Err(format!(
            "missing ordered half-close, transaction outcome or 499 for {id}"
        ));
    }
    Ok(if outcome == Some("rolled_back") {
        Outcome::RolledBack
    } else {
        Outcome::Committed
    })
}

pub(super) fn interrupt(
    child: &mut std::process::Child,
    stream: &std::net::TcpStream,
) -> Result<(), String> {
    let out = child.stdout.take().ok_or("missing barrier output")?;
    let mut input = child.stdin.take().ok_or("missing barrier input")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("slime-replay-barrier".into())
        .spawn(move || {
            let mut reader = BufReader::new(out);
            let mut line = Vec::new();
            use std::io::Read;
            while let Ok(1..) = reader.by_ref().take(4096).read_until(b'\n', &mut line) {
                if line == b"before_commit\n" {
                    let _ = tx.send(());
                    // Drain subsequent notifications so the server cannot block.
                    let _ = std::io::copy(&mut reader, &mut std::io::sink());
                    return;
                }
                if !line.ends_with(b"\n") {
                    return;
                }
                line.clear();
            }
        })
        .map_err(|e| e.to_string())?;
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|_| "missing before_commit barrier")?;
    stream
        .shutdown(std::net::Shutdown::Write)
        .map_err(|e| e.to_string())?;
    input.write_all(b"await_eof\n").map_err(|e| e.to_string())?;
    // Dropping stdin releases any later barrier on the retry. The capture
    // must independently confirm EOF before the selected transaction ended.
    Ok(())
}
