//! End-to-end Wave 4D `slime cluster` CLI tests spawning real `slime` OS processes:
//! - `cluster plan` on real `.slime` compute pipelines (+ impure/cycle fail-closed controls)
//! - `cluster worker` + `cluster run` over authenticated `SLMCLST2` TCP with `env:` secret and checkpoint resume
//! - `cluster verify` spawning real worker processes, SIGKILLing mid-run, recovering with zero repeated effects,
//!   and verifying exact 256-bit SHA-256 weight parity against single-node execution.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn tmp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("slime-w4d-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

#[test]
fn cluster_plan_places_valid_pipeline_and_rejects_bad_topology_and_impure() {
    let dir = tmp_dir("plan");
    let ok_src = dir.join("ok.slime");
    fs::write(
        &ok_src,
        "@cpu_gpu\nfn scale(x: f32) -> f32 { x * 2.0f32 }\n@cpu_gpu\nfn bias(x: f32, offset: f32) -> f32 { x + offset }\n@cpu_gpu\nfn combine(a: f32, b: f32) -> f32 { a + b }\nfn pipeline(xs: f32, ys: f32) -> f32 {\n    let a = bias(scale(xs), 3.0f32)\n    combine(a, ys)\n}\n",
    )
    .expect("write ok.slime");

    let out = Command::new(slime_bin())
        .args(["cluster", "plan", ok_src.to_str().expect("utf8"), "--elems", "64", "--json"])
        .output()
        .expect("run cluster plan");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("\"subcommand\":\"plan\""), "stdout: {s}");
    assert!(s.contains("\"has_side_effect_boundaries\":false"), "stdout: {s}");

    // Bad topology JSON fails closed.
    let bad_topo = Command::new(slime_bin())
        .args(["cluster", "plan", ok_src.to_str().expect("utf8"), "--elems", "64", "--topology", "{\"nodes\":[]}", "--json"])
        .output()
        .expect("run bad topo");
    assert!(!bad_topo.status.success());

    // Impure GPU kernel fails closed.
    let imp_src = dir.join("impure.slime");
    fs::write(
        &imp_src,
        "@cpu_gpu\nfn bad(x: f32) -> f32 uses { Fs } { x }\nfn pipeline(xs: f32) -> f32 { bad(xs) }\n",
    )
    .expect("write impure.slime");
    let bad_imp = Command::new(slime_bin())
        .args(["cluster", "plan", imp_src.to_str().expect("utf8"), "--elems", "16", "--json"])
        .output()
        .expect("run impure plan");
    assert!(!bad_imp.status.success());

    // UTF-8 host names parse without Latin-1 corruption; duplicate keys and duplicate node ids fail closed.
    let utf8_topo = "{\"nodes\":[{\"id\":0,\"host\":\"nøde-α\",\"devices\":[\"cpu\"],\"mem_bytes\":67108864,\"link_bw_bps\":10000000000}]}";
    let utf8_out = Command::new(slime_bin())
        .args(["cluster", "plan", ok_src.to_str().expect("utf8"), "--elems", "64", "--topology", utf8_topo, "--json"])
        .output()
        .expect("run utf8 topo");
    assert!(utf8_out.status.success(), "stderr: {}", String::from_utf8_lossy(&utf8_out.stderr));

    let dup_key = "{\"nodes\":[{\"id\":0,\"id\":1,\"host\":\"a\",\"devices\":[\"cpu\"],\"mem_bytes\":67108864,\"link_bw_bps\":10000000000}]}";
    assert!(!Command::new(slime_bin())
        .args(["cluster", "plan", ok_src.to_str().expect("utf8"), "--elems", "64", "--topology", dup_key])
        .output()
        .expect("run dup key")
        .status
        .success());

    let dup_id = "{\"nodes\":[{\"id\":0,\"host\":\"a\",\"devices\":[\"cpu\"],\"mem_bytes\":67108864,\"link_bw_bps\":10000000000},{\"id\":0,\"host\":\"b\",\"devices\":[\"cpu\"],\"mem_bytes\":67108864,\"link_bw_bps\":10000000000}]}";
    assert!(!Command::new(slime_bin())
        .args(["cluster", "plan", ok_src.to_str().expect("utf8"), "--elems", "64", "--topology", dup_id])
        .output()
        .expect("run dup id")
        .status
        .success());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cluster_cli_rejects_bad_kill_step_empty_workers_and_post_handshake_tamper() {
    let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    // --kill-step >= --steps must fail closed instead of succeeding with recoveries=0.
    let bad_kill = Command::new(slime_bin())
        .args(["cluster", "verify", "--workers", "2", "--steps", "4", "--kill-step", "99", "--json"])
        .output()
        .expect("run bad kill-step");
    assert!(!bad_kill.status.success(), "expected failure for --kill-step 99 >= 4");
    let bad_kill_eq = Command::new(slime_bin())
        .args(["cluster", "verify", "--workers", "2", "--steps", "4", "--kill-step", "4"])
        .output()
        .expect("run equal kill-step");
    assert!(!bad_kill_eq.status.success(), "expected failure for --kill-step 4 >= 4");

    // Empty slots in --workers must fail closed rather than silently collapsing.
    for bad_w in ["127.0.0.1:1,,127.0.0.1:2", ",127.0.0.1:1", "127.0.0.1:1,", "   "] {
        let out = Command::new(slime_bin())
            .args(["cluster", "run", "--workers", bad_w, "--secret", "env:W4D_BAD_W_KEY"])
            .env("W4D_BAD_W_KEY", secret)
            .output()
            .expect("run bad --workers");
        assert!(!out.status.success(), "expected failure for --workers `{bad_w}`");
    }

    // Worker rejects post-handshake corrupted frames with non-zero exit (not silent Ok(())).
    let mut worker = Command::new(slime_bin())
        .args(["cluster", "worker", "--listen", "127.0.0.1:0", "--rank", "0", "--world-size", "1", "--secret", "env:W4D_MAC_KEY"])
        .env("W4D_MAC_KEY", secret)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn worker");
    let mut ready = String::new();
    BufReader::new(worker.stdout.take().expect("stdout")).read_line(&mut ready).expect("READY");
    let addr = ready.trim().strip_prefix("READY ").expect("READY prefix");
    {
        use std::io::Write;
        use std::net::TcpStream;
        use slime_cluster::{
            auth::{fresh_session_challenge, peer_auth_proof, read_frame_v2_expected_dir, verify_peer_auth_proof, write_frame_v2_dir, DIR_C2W, DIR_W2C},
            wire::{Frame, FrameType},
            SessionKey,
        };
        let master = SessionKey::from_hex(secret).expect("key");
        let mut st = TcpStream::connect(addr).expect("connect");
        let ch = fresh_session_challenge(0, 7);
        let proof = peer_auth_proof(&master, "coord->rank-0", &ch);
        let mut payload = Vec::with_capacity(48);
        payload.extend_from_slice(&ch);
        payload.extend_from_slice(&proof);
        write_frame_v2_dir(&mut st, &Frame { frame_type: FrameType::Ack, epoch: 1, rank: 0, seq: 0, payload }, &master, DIR_C2W).expect("hs");
        let (ack, _) = read_frame_v2_expected_dir(&mut st, &master, Some(DIR_W2C)).expect("ack");
        verify_peer_auth_proof(&master, "rank-0->coord", &ch, &ack.payload).expect("ack proof");
        st.write_all(b"GARBAGE!").expect("write garbage");
        st.flush().expect("flush");
    }
    let status = worker.wait().expect("wait worker");
    assert!(!status.success(), "expected worker failure on post-handshake corrupted bytes");

    // Verify verify_multi_process_with_faults reaps spawned workers on early error (directory as snapshot_path).
    let dir = tmp_dir("reap");
    let res = slime_cluster::worker::verify_multi_process_with_faults(
        &slime_bin(),
        &dir,
        secret,
        &slime_cluster::TrainClusterConfig { seed: 7, steps: 2, total_batch: 4, world_size: 2, lr: 0.05, extra_iters: 1, kill_steps: vec![1] },
    );
    assert!(res.is_err(), "expected error when snapshot_path is a directory");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cluster_verify_sigkill_recovery_matches_single_node_sha256() {
    let out = Command::new(slime_bin())
        .args(["cluster", "verify", "--workers", "2", "--steps", "6", "--kill-step", "3", "--json"])
        .output()
        .expect("run cluster verify");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("\"parity_exact\":true"), "stdout: {s}");
    assert!(s.contains("\"recoveries\":1"), "stdout: {s}");
    assert!(s.contains("\"unique_effects_committed\":6"), "stdout: {s}");
    assert!(s.contains("\"effect_executions\":6"), "stdout: {s}");
}

#[test]
fn cluster_worker_and_run_execute_over_authenticated_slmclst2_tcp() {
    let dir = tmp_dir("run");
    let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let mut children = Vec::new();
    let mut addrs = Vec::new();
    for rank in 0..2 {
        let mut child = Command::new(slime_bin())
            .args([
                "cluster", "worker", "--listen", "127.0.0.1:0",
                "--rank", &rank.to_string(), "--world-size", "2", "--secret", "env:W4D_TEST_KEY",
            ])
            .env("W4D_TEST_KEY", secret)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn worker");
        let stdout = child.stdout.take().expect("worker stdout");
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).expect("read READY");
        let addr = line.trim().strip_prefix("READY ").expect("READY prefix").to_owned();
        children.push(child);
        addrs.push(addr);
    }

    let run_out = Command::new(slime_bin())
        .args([
            "cluster", "run",
            "--workers", &addrs.join(","),
            "--secret", "env:W4D_TEST_KEY",
            "--steps", "4",
            "--batch", "8",
            "--checkpoint-dir", dir.to_str().expect("utf8"),
            "--json",
        ])
        .env("W4D_TEST_KEY", secret)
        .output()
        .expect("run cluster run");
    for mut c in children {
        let st = c.wait().expect("wait worker");
        assert!(st.success(), "worker exited with {st}");
    }
    assert!(run_out.status.success(), "stderr: {}", String::from_utf8_lossy(&run_out.stderr));
    let s = String::from_utf8_lossy(&run_out.stdout);
    assert!(s.contains("\"unique_effects_committed\":4"), "stdout: {s}");
    assert!(s.contains("\"effect_executions\":4"), "stdout: {s}");
    assert!(dir.join("checkpoint.slmsnap").is_file());
    let _ = fs::remove_dir_all(&dir);
}
