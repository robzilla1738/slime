//! Native rewind must select the last observed image, regardless of handle order.
use slime_replay::{
    mini_json::Json, rewind_archive, LogicalHandle, RequestArchive, RequestEvent, RequestHeader,
    RunEventKind, EXIT_PASS,
};
use RunEventKind::{TxCommitIntent, TxOutcome, TxPrestate};

fn image(connection: Option<u64>, mode: &str, ids: &[i64]) -> Json {
    let rows = ids
        .iter()
        .map(|&id| {
            let mut row = vec![
                ("pk", Json::s(id.to_string())),
                ("version", Json::Uint(1)),
                (
                    "cols",
                    Json::obj([(
                        "id",
                        Json::obj([("t", Json::s("i64")), ("v", Json::Int(id))]),
                    )]),
                ),
            ];
            if connection.is_some() {
                row.push(("rowid", Json::Int(id)));
                if mode == "changes" {
                    row.push(("op", Json::s("put")));
                }
            }
            Json::obj(row)
        })
        .collect();
    let mut table = vec![
        ("table", Json::s("orders")),
        ("columns", Json::Arr(vec![Json::s("id")])),
        ("pk_column", Json::s("id")),
        ("schema_version", Json::Uint(1)),
        ("user_version", Json::Uint(0)),
        (
            if mode == "base" { "rows" } else { "delta" },
            Json::Arr(rows),
        ),
    ];
    if let Some(conn) = connection {
        table.extend([
            ("connection", Json::Uint(conn)),
            ("delta_version", Json::Uint(1)),
            ("snapshot", Json::s(mode)),
        ]);
    }
    Json::obj([("tables", Json::Arr(vec![Json::obj(table)]))])
}

fn transaction(archive: &mut RequestArchive, tx: u32, before: Json, after: Json, outcome: &str) {
    for (kind, payload) in [
        (TxPrestate, before),
        (TxCommitIntent, after),
        (TxOutcome, Json::obj([("outcome", Json::s(outcome))])),
    ] {
        archive.events.push(RequestEvent {
            seq: archive.events.len() as u64 + 1,
            task_id: 0,
            request_id: tx.to_string(),
            handle: LogicalHandle::new(1, tx),
            monotonic_ns: None,
            span: None,
            callers: vec![],
            kind,
            payload,
        });
    }
}

fn ids(archive: &RequestArchive, at: &str) -> Result<Vec<i64>, String> {
    let archive = RequestArchive::decode(&archive.encode()?)?;
    let report = rewind_archive(&archive, "check.slimerun", None, Some(at), 0);
    assert_eq!(report.exit_code, EXIT_PASS, "{}", report.detail);
    report.extra_fields["db_state"]
        .get("orders")
        .and_then(Json::as_arr)
        .ok_or("missing orders")?
        .iter()
        .map(|r| {
            r.get("cols")
                .and_then(|cols| cols.get("id"))
                .and_then(Json::as_i64)
                .ok_or_else(|| "missing id".to_owned())
        })
        .collect()
}

#[test]
fn lower_connection_handle_can_commit_last() -> Result<(), String> {
    let mut archive = RequestArchive::new(RequestHeader::default());
    transaction(
        &mut archive,
        1,
        image(Some(9), "base", &[]),
        image(Some(9), "changes", &[1]),
        "committed",
    );
    transaction(
        &mut archive,
        2,
        image(Some(4), "base", &[1]),
        image(Some(4), "changes", &[2]),
        "committed",
    );
    assert_eq!(ids(&archive, "5")?, [1]);
    assert_eq!(ids(&archive, "end")?, [1, 2]);
    Ok(())
}

#[test]
fn full_snapshots_replace_instead_of_upserting() -> Result<(), String> {
    let mut archive = RequestArchive::new(RequestHeader::default());
    let full = |ids| image(None, "base", ids);
    transaction(&mut archive, 1, full(&[1, 2]), full(&[]), "rolled_back");
    transaction(&mut archive, 2, full(&[1, 2]), full(&[2]), "committed");
    transaction(&mut archive, 3, full(&[2]), full(&[]), "committed");
    assert_eq!(ids(&archive, "3")?, [1, 2]);
    assert_eq!(ids(&archive, "5")?, [1, 2]);
    assert_eq!(ids(&archive, "6")?, [2]);
    assert!(ids(&archive, "end")?.is_empty());
    Ok(())
}

#[test]
fn rollback_discards_full_intent_and_preserves_delta_baseline() -> Result<(), String> {
    let mut archive = RequestArchive::new(RequestHeader::default());
    transaction(
        &mut archive,
        1,
        image(Some(9), "base", &[1]),
        image(None, "base", &[]),
        "rolled_back",
    );
    transaction(
        &mut archive,
        2,
        image(Some(9), "ref", &[]),
        image(Some(9), "changes", &[2]),
        "committed",
    );
    transaction(
        &mut archive,
        3,
        image(Some(9), "ref", &[]),
        image(None, "base", &[]),
        "committed",
    );
    assert_eq!(ids(&archive, "3")?, [1]);
    assert_eq!(ids(&archive, "8")?, [1, 2]);
    assert!(ids(&archive, "end")?.is_empty());
    Ok(())
}

#[test]
fn handle_free_prestate_does_not_override_portable_writes() -> Result<(), String> {
    let mut archive = RequestArchive::new(RequestHeader::default());
    let delete = Json::obj([
        ("op", Json::s("delete")),
        ("table", Json::s("orders")),
        ("pk", Json::s("2")),
    ]);
    transaction(
        &mut archive,
        1,
        image(None, "base", &[1, 2]),
        Json::obj([("writes", Json::Arr(vec![delete]))]),
        "committed",
    );
    archive.events[0].handle = None;
    assert_eq!(ids(&archive, "end")?, [1]);
    Ok(())
}

#[test]
fn a_legacy_crash_before_the_outcome_never_applies_the_intent() -> Result<(), String> {
    let mut archive = RequestArchive::new(RequestHeader::default());
    transaction(
        &mut archive,
        1,
        image(None, "base", &[1]),
        image(None, "base", &[]),
        "committed",
    );
    archive.events.pop();
    let partial = RequestArchive::decode(&archive.encode()?)?;
    let report = rewind_archive(&partial, "crash.slimerun", None, None, 0);
    assert_eq!(report.exit_code, slime_replay::EXIT_INCONCLUSIVE);
    assert_eq!(
        report.extra_fields["db_state"]
            .get("orders")
            .and_then(Json::as_arr)
            .map(<[Json]>::len),
        Some(1),
    );
    Ok(())
}

#[test]
fn complete_delta_history_still_requires_an_outcome() -> Result<(), String> {
    let mut archive = RequestArchive::new(RequestHeader::default());
    transaction(
        &mut archive,
        1,
        image(Some(4), "base", &[]),
        image(Some(4), "changes", &[1]),
        "committed",
    );
    archive.events.pop();
    let decoded = RequestArchive::decode(&archive.encode()?);
    assert!(matches!(decoded, Err(ref error) if error == "missing delta outcome"));
    Ok(())
}

#[test]
fn full_image_without_connection_cannot_invalidate_another_chain() -> Result<(), String> {
    let mut archive = RequestArchive::new(RequestHeader::default());
    transaction(
        &mut archive,
        1,
        image(Some(9), "base", &[1]),
        image(Some(9), "changes", &[2]),
        "committed",
    );
    transaction(
        &mut archive,
        2,
        image(None, "base", &[3]),
        image(None, "base", &[4]),
        "committed",
    );
    transaction(
        &mut archive,
        3,
        image(Some(9), "ref", &[]),
        image(Some(9), "changes", &[5]),
        "committed",
    );
    assert_eq!(ids(&archive, "6")?, [4]);
    assert_eq!(ids(&archive, "7")?, [1, 2]);
    assert_eq!(ids(&archive, "end")?, [1, 2, 5]);
    Ok(())
}

#[test]
fn uncertain_or_missing_outcome_cannot_be_masked_by_a_sibling_commit() -> Result<(), String> {
    for interrupted in [false, true] {
        let mut archive = RequestArchive::new(RequestHeader::default());
        transaction(
            &mut archive,
            1,
            image(None, "base", &[1]),
            image(None, "base", &[]),
            if interrupted {
                "committed"
            } else {
                "uncertain"
            },
        );
        transaction(
            &mut archive,
            2,
            image(None, "base", &[2]),
            image(None, "base", &[]),
            "committed",
        );
        if interrupted {
            archive.events.pop();
        }
        for event in &mut archive.events {
            event.request_id = "A".into();
        }
        let partial = RequestArchive::decode(&archive.encode()?)?;
        let report = rewind_archive(&partial, "ambiguous.slimerun", None, None, 0);
        assert_eq!(report.exit_code, slime_replay::EXIT_INCONCLUSIVE);
        assert!(report
            .missing_evidence
            .iter()
            .any(|s| s == "ambiguous_commit:A"));
    }
    Ok(())
}
