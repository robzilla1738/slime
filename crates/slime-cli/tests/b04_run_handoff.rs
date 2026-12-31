//! Recording decisions survive the handoff to either development execution engine.
use std::fs;
use std::process::Command;

#[test]
fn backend_results_and_recording_modes() {
    let file = std::env::temp_dir().join(format!("slime-b04-handoff-{}.slime", std::process::id()));
    fs::write(&file, "pub fn main() -> i32 { 0 }\n").expect("source");
    for backend in ["vm", "tiered", "jit"] {
        for policy in [None, Some("off"), Some("failed"), Some("all")] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
            cmd.arg("run")
                .arg(&file)
                .args(["--json", "--backend", backend]);
            if let Some(mode) = policy {
                cmd.args(["--record", mode]);
            }
            let out = cmd.output().expect("run");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            if policy == Some("all") {
                assert!(!out.status.success());
                assert!(
                    stderr.contains("E_INCONCLUSIVE_UNSUPPORTED_EFFECT")
                        || stdout.contains("E_INCONCLUSIVE_UNSUPPORTED_EFFECT"),
                    "{stdout} {stderr}"
                );
                continue;
            }
            assert!(out.status.success(), "{stdout} {stderr}");
            assert!(
                stdout.contains(&format!(r#""backend":"{backend}""#))
                    && stdout.contains(r#""result":0"#),
                "{stdout}"
            );
            if let Some(mode) = policy {
                assert!(
                    stdout.contains(&format!(r#""record_mode":"{mode}""#))
                        && stdout.contains(r#""recording":null"#),
                    "{stdout}"
                );
            } else {
                assert!(!stdout.contains("recording"), "{stdout}");
            }
        }
    }
    fs::remove_file(file).expect("fixture cleanup");
}

#[test]
fn explicit_service_recording_survives_session_linking() {
    use slime_replay::request_run::RequestArchive;
    let file = std::env::temp_dir().join(format!("slime-b04-service-{}.slime", std::process::id()));
    fs::write(
        &file,
        include_str!("../../../onboarding/starters/service/src/main.slime"),
    )
    .expect("service");
    for backend in ["tiered", "jit"] {
        let dest = file.with_extension(format!("{backend}.slimerun"));
        let out = Command::new(env!("CARGO_BIN_EXE_slime"))
            .arg("run")
            .arg(&file)
            .args([
                "--json",
                "--backend",
                backend,
                "--record",
                "all",
                "--record-out",
            ])
            .arg(&dest)
            .output()
            .expect("record");
        assert!(out.status.success(), "{out:?}");
        let archive = RequestArchive::decode(&fs::read(&dest).expect("recording")).expect("decode");
        assert_eq!(archive.header.handler_fn, "handle_request");
        assert!(!archive.events.is_empty() && !archive.truncated_tail);
        fs::remove_file(dest).expect("recording cleanup");
    }
    fs::remove_file(file).expect("source cleanup");
}
