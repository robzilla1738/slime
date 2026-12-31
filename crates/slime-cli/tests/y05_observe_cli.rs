//! CLI integration tests for `slime observe` (`Y05`).

use std::fs;
use std::process::Command;

use slime_replay::mini_json::Json;
use slime_replay::request_run::{RequestArchive, RequestEvent, RequestHeader};
use slime_replay::slimerun::RunEventKind;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn observe_export_profile_and_isolation_end_to_end() {
    let dir = std::env::temp_dir().join(format!("slime-y05-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");

    let secret = "sk_live_CLI_SECRET_TOKEN_777";
    let mut archive = RequestArchive::new(RequestHeader::default());
    archive.events = vec![
        RequestEvent {
            seq: 1,
            kind: RunEventKind::RequestStart,
            task_id: 1,
            request_id: "r1".into(),
            handle: None,
            monotonic_ns: Some(1_000_000),
            span: None,
            callers: Vec::new(),
            payload: Json::obj([
                ("op", Json::s("http.import")),
                ("tenant_id", Json::s("alpha")),
                ("authorization", Json::s(format!("Bearer {secret}"))),
            ]),
        },
        RequestEvent {
            seq: 2,
            kind: RunEventKind::TxOutcome,
            task_id: 1,
            request_id: "r1".into(),
            handle: None,
            monotonic_ns: Some(250_000_000),
            span: None,
            callers: Vec::new(),
            payload: Json::obj([
                ("op", Json::s("db.commit")),
                ("tenant_id", Json::s("alpha")),
                ("duration_ms", Json::Uint(249)),
                ("outcome", Json::s("failed")),
            ]),
        },
    ];
    let rec_path = dir.join("run.slimerun");
    fs::write(&rec_path, archive.encode().expect("encode")).expect("write recording");

    let otlp = Command::new(slime_bin())
        .args(["observe", "export", rec_path.to_str().expect("utf8"), "--format", "otlp"])
        .output()
        .expect("run observe export");
    assert!(otlp.status.success(), "{:?}", otlp);
    let otlp_text = String::from_utf8(otlp.stdout).expect("utf8");
    assert!(otlp_text.contains("resourceSpans"));
    assert!(!otlp_text.contains(secret));

    let prof = Command::new(slime_bin())
        .args(["observe", "profile", rec_path.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run observe profile");
    assert!(prof.status.success(), "{:?}", prof);
    let prof_text = String::from_utf8(prof.stdout).expect("utf8");
    assert!(prof_text.contains("slow_storage_io"));

    let iso = Command::new(slime_bin())
        .args([
            "observe",
            "verify-isolation",
            rec_path.to_str().expect("utf8"),
            "--secret",
            secret,
            "--tenant",
            "alpha=ALPHA_OK",
            "--tenant",
            "bravo=BRAVO_NO",
            "--json",
        ])
        .output()
        .expect("run observe verify-isolation");
    assert!(iso.status.success(), "{:?}", iso);
    assert!(String::from_utf8(iso.stdout).expect("utf8").contains("\"ok\":true"));

    let _ = fs::remove_dir_all(&dir);
}
