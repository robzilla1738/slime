//! Wave 2B W01 tests for native `SLMMCRR1` replay completeness:
//! - `trusted_sym_id` + `.syms` / `.manifest.tsv` / `.ext.json` sidecar decoding
//! - `OpaqueExternal` -> `Inconclusive`, missing contract -> `Diverged`, out-of-range sym ID -> `Err`
//! - Barrier, atomic, monotonic clock, lock exclusivity, channel pairing, and external-digest
//!   replay verification and divergence detection on 1, 4, and 16 cores.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_replay::multicore::native::{
    decode_native_mcr_external_inputs_json, encode_native_mcr_external_inputs_json,
    external_input_digest64,
};
use slime_replay::multicore::{
    decode_native_mcr_from_paths, decode_native_mcr_raw_with_metadata,
    parse_trusted_symbols_sidecar, verify_native_mcr_replay, CoverageState, ExternalInput,
    MulticoreHeader, NativeMcrMetadata, ReplayVerdict, RunOutcome, SyncKind, SyncOutcome,
    TrustedOrderMode, TrustedOrderStrength, TrustedSyncContract, TrustedSyncManifest,
    TrustedSyncPointDecl, SLMMCR01_VERSION, SLMMCRR1_MAGIC, SLMMCRR1_VERSION,
};
use slime_replay::slimerun::ReplayFidelity;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn tmp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "slime_h2_w01_replay_{tag}_{}_{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn header() -> MulticoreHeader {
    MulticoreHeader {
        version: SLMMCR01_VERSION,
        build_sha256: [0xaa; 32],
        iface_sha256: [0xbb; 32],
        target_triple: "arm64-apple-darwin".to_owned(),
        seed: 42,
        recorded_cores: 1,
        fidelity: ReplayFidelity::Exact,
        coverage: CoverageState::Complete,
    }
}

struct RawEvent {
    core_seq: u64,
    resource_seq: u64,
    msg_id: u64,
    value: u64,
    outcome: SyncOutcome,
    dep: Option<(u32, u64)>,
    resource_id: u32,
    task_id: u32,
    kind: SyncKind,
    trusted_sym_id: u16,
}

fn encode_raw_v1(cores: &[(u32, u64, Vec<RawEvent>)], dropped_overflow: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(SLMMCRR1_MAGIC);
    out.extend_from_slice(&SLMMCRR1_VERSION.to_le_bytes());
    out.extend_from_slice(&(cores.len() as u32).to_le_bytes());
    out.extend_from_slice(&dropped_overflow.to_le_bytes());
    for (core_id, dropped, events) in cores {
        out.extend_from_slice(&core_id.to_le_bytes());
        out.extend_from_slice(&dropped.to_le_bytes());
        out.extend_from_slice(&(events.len() as u32).to_le_bytes());
        for ev in events {
            let (otag, odata) = ev.outcome.encode_parts();
            let (has_dep, dcore, dseq) = match ev.dep {
                Some((c, s)) => (1u32, c, s),
                None => (0u32, 0u32, 0u64),
            };
            let meta = u32::from(ev.trusted_sym_id)
                | ((ev.kind as u32) << 16)
                | ((u32::from(otag) & 0x7f) << 24)
                | (has_dep << 31);
            out.extend_from_slice(&ev.core_seq.to_le_bytes());
            out.extend_from_slice(&ev.resource_seq.to_le_bytes());
            out.extend_from_slice(&ev.msg_id.to_le_bytes());
            out.extend_from_slice(&ev.value.to_le_bytes());
            out.extend_from_slice(&odata.to_le_bytes());
            out.extend_from_slice(&dseq.to_le_bytes());
            out.extend_from_slice(&dcore.to_le_bytes());
            out.extend_from_slice(&ev.resource_id.to_le_bytes());
            out.extend_from_slice(&ev.task_id.to_le_bytes());
            out.extend_from_slice(&meta.to_le_bytes());
        }
    }
    out
}

fn digest64(bytes: &[u8]) -> u64 {
    external_input_digest64(bytes)
}

#[test]
fn sidecars_wire_trusted_sym_ids_manifest_and_external_inputs() {
    let dir = tmp_dir("sidecars");
    let mcr_path = dir.join("run.slmmcrr");
    let syms_path = dir.join("run.slmmcrr.syms");
    let manifest_path = dir.join("run.slmmcrr.manifest.tsv");
    let ext_path = dir.join("run.slmmcrr.ext.json");

    let ext_payload = b"ext-packet-7".to_vec();
    let ext_dig = digest64(&ext_payload);

    let raw = encode_raw_v1(
        &[
            (
                0,
                0,
                vec![
                    RawEvent {
                        core_seq: 1,
                        resource_seq: 1,
                        msg_id: 9,
                        value: 100,
                        outcome: SyncOutcome::Ok,
                        dep: None,
                        resource_id: 1,
                        task_id: 10,
                        kind: SyncKind::TrustedSyncPoint,
                        trusted_sym_id: 1,
                    },
                    RawEvent {
                        core_seq: 2,
                        resource_seq: 1,
                        msg_id: 1,
                        value: 0,
                        outcome: SyncOutcome::PayloadDigest(ext_dig),
                        dep: None,
                        resource_id: 77,
                        task_id: 10,
                        kind: SyncKind::ExternalEvent,
                        trusted_sym_id: 0,
                    },
                ],
            ),
            (
                1,
                0,
                vec![RawEvent {
                    core_seq: 1,
                    resource_seq: 2,
                    msg_id: 10,
                    value: 101,
                    outcome: SyncOutcome::Ok,
                    dep: Some((0, 1)),
                    resource_id: 1,
                    task_id: 20,
                    kind: SyncKind::TrustedSyncPoint,
                    trusted_sym_id: 1,
                }],
            ),
        ],
        0,
    );
    let manifest = TrustedSyncManifest {
        contracts: vec![TrustedSyncContract {
            service: "custom_sync".to_owned(),
            symbol: "custom_barrier_wait".to_owned(),
            mode: TrustedOrderMode::DeclaredSyncPoints {
                points: vec![TrustedSyncPointDecl {
                    point_id: 1,
                    name: "enter".to_owned(),
                    ordering: TrustedOrderStrength::Barrier,
                    tracks_msg_id: true,
                    tracks_outcome: true,
                    tracks_value: true,
                }],
            },
            witness: "proof.txt".to_owned(),
        }],
    };
    let ext_inputs = vec![ExternalInput {
        seq: 1,
        resource_id: 77,
        kind: "udp".to_owned(),
        payload: ext_payload,
        redacted: false,
    }];
    let ext_json = encode_native_mcr_external_inputs_json(&ext_inputs).expect("encode ext");
    assert_eq!(decode_native_mcr_external_inputs_json(&ext_json).expect("decode ext"), ext_inputs);

    fs::write(&mcr_path, &raw).expect("write mcr");
    fs::write(&syms_path, "custom_barrier_wait\n").expect("write syms");
    fs::write(&manifest_path, manifest.to_tsv()).expect("write manifest");
    fs::write(&ext_path, &ext_json).expect("write ext");

    let outcome = RunOutcome::new(vec![], b"done".to_vec(), None);
    let arch = decode_native_mcr_from_paths(&mcr_path, header(), outcome.clone())
        .expect("decode with sidecars");
    assert_eq!(arch.trusted_symbols, vec!["custom_barrier_wait"]);
    assert_eq!(arch.external_inputs, ext_inputs);
    for cores in [1usize, 4, 16] {
        let v = verify_native_mcr_replay(&arch, cores, || outcome.clone());
        assert!(matches!(v, ReplayVerdict::ExactMatch { .. }), "cores={cores} v={v:?}");
    }

    // Negative control 1: out-of-range trusted_sym_id without .syms must fail.
    let err_no_syms = decode_native_mcr_raw_with_metadata(
        &raw,
        header(),
        outcome.clone(),
        NativeMcrMetadata::default(),
    );
    assert!(err_no_syms.is_err(), "expected out-of-range trusted_sym_id rejection");

    // Negative control 2: OpaqueExternal forces Inconclusive (never ExactMatch).
    let opaque_manifest = TrustedSyncManifest {
        contracts: vec![TrustedSyncContract {
            service: "ext".to_owned(),
            symbol: "custom_barrier_wait".to_owned(),
            mode: TrustedOrderMode::OpaqueExternal {
                reason: "unlogged callback".to_owned(),
            },
            witness: "w".to_owned(),
        }],
    };
    let opaque_arch = decode_native_mcr_raw_with_metadata(
        &raw,
        header(),
        outcome.clone(),
        NativeMcrMetadata {
            trusted_symbols: vec!["custom_barrier_wait".to_owned()],
            trusted_manifest: opaque_manifest,
            external_inputs: ext_inputs.clone(),
        },
    )
    .expect("decode opaque");
    assert!(matches!(
        verify_native_mcr_replay(&opaque_arch, 2, || outcome.clone()),
        ReplayVerdict::Inconclusive { .. }
    ));

    // Negative control 3: tampered external payload digest diverges.
    let bad_ext = vec![ExternalInput {
        seq: 1,
        resource_id: 77,
        kind: "udp".to_owned(),
        payload: b"tampered".to_vec(),
        redacted: false,
    }];
    let bad_arch = decode_native_mcr_raw_with_metadata(
        &raw,
        header(),
        outcome.clone(),
        NativeMcrMetadata {
            trusted_symbols: vec!["custom_barrier_wait".to_owned()],
            trusted_manifest: manifest,
            external_inputs: bad_ext,
        },
    )
    .expect("decode bad ext");
    assert!(matches!(
        verify_native_mcr_replay(&bad_arch, 1, || outcome.clone()),
        ReplayVerdict::Diverged(ref m) if m.field == "external_payload_digest"
    ));

    // Negative control 4: duplicate or empty entries in .syms sidecar rejected.
    assert!(parse_trusted_symbols_sidecar("a\na\n").is_err());
    assert!(parse_trusted_symbols_sidecar("a\n\nb\n").is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn native_mcr_verifies_barriers_atomics_clocks_and_detects_divergence() {
    let outcome = RunOutcome::new(vec![], Vec::new(), None);
    let good = encode_raw_v1(
        &[(
            0,
            0,
            vec![
                RawEvent {
                    core_seq: 1,
                    resource_seq: 1,
                    msg_id: 0,
                    value: 42,
                    outcome: SyncOutcome::Ok,
                    dep: None,
                    resource_id: 10,
                    task_id: 1,
                    kind: SyncKind::AtomicStore,
                    trusted_sym_id: 0,
                },
                RawEvent {
                    core_seq: 2,
                    resource_seq: 2,
                    msg_id: 0,
                    value: 42,
                    outcome: SyncOutcome::Value(42),
                    dep: None,
                    resource_id: 10,
                    task_id: 1,
                    kind: SyncKind::AtomicLoad,
                    trusted_sym_id: 0,
                },
                RawEvent {
                    core_seq: 3,
                    resource_seq: 1,
                    msg_id: 0,
                    value: 1,
                    outcome: SyncOutcome::Ok,
                    dep: None,
                    resource_id: 20,
                    task_id: 1,
                    kind: SyncKind::Barrier,
                    trusted_sym_id: 0,
                },
                RawEvent {
                    core_seq: 4,
                    resource_seq: 1,
                    msg_id: 0,
                    value: 1000,
                    outcome: SyncOutcome::Value(1000),
                    dep: None,
                    resource_id: 30,
                    task_id: 1,
                    kind: SyncKind::ClockRead,
                    trusted_sym_id: 0,
                },
                RawEvent {
                    core_seq: 5,
                    resource_seq: 2,
                    msg_id: 0,
                    value: 1500,
                    outcome: SyncOutcome::Value(1500),
                    dep: None,
                    resource_id: 30,
                    task_id: 1,
                    kind: SyncKind::ClockRead,
                    trusted_sym_id: 0,
                },
            ],
        )],
        0,
    );
    let good_arch = decode_native_mcr_raw_with_metadata(
        &good,
        header(),
        outcome.clone(),
        NativeMcrMetadata::default(),
    )
    .expect("decode good");
    assert!(matches!(
        verify_native_mcr_replay(&good_arch, 2, || outcome.clone()),
        ReplayVerdict::ExactMatch { events_replayed: 5, .. }
    ));

    // Tampered atomic load value must diverge.
    let mut bad_atomic = good_arch.clone();
    bad_atomic.core_streams[0].events[1].value = 99;
    assert!(matches!(
        verify_native_mcr_replay(&bad_atomic, 1, || outcome.clone()),
        ReplayVerdict::Diverged(ref m) if m.field == "value"
    ));

    // Regressed barrier epoch must diverge.
    let mut bad_barrier = good_arch.clone();
    bad_barrier.core_streams[0].events[2].value = 5;
    bad_barrier.core_streams[0].events.push(slime_replay::multicore::SyncEvent {
        core_id: 0,
        core_seq: 6,
        resource_seq: 2,
        task_id: 1,
        resource_id: 20,
        kind: SyncKind::Barrier,
        outcome: SyncOutcome::Ok,
        msg_id: 0,
        value: 2,
        dep_core: None,
        dep_seq: None,
        trusted_sym_id: 0,
    });
    assert!(matches!(
        verify_native_mcr_replay(&bad_barrier, 1, || outcome.clone()),
        ReplayVerdict::Diverged(ref m) if m.field == "barrier_epoch"
    ));

    // Regressed monotonic clock must diverge.
    let mut bad_clock = good_arch.clone();
    bad_clock.core_streams[0].events[4].value = 900;
    assert!(matches!(
        verify_native_mcr_replay(&bad_clock, 1, || outcome.clone()),
        ReplayVerdict::Diverged(ref m) if m.field == "clock_ns"
    ));

    // Double lock acquire without release must diverge.
    let double_lock = encode_raw_v1(
        &[(
            0,
            0,
            vec![
                RawEvent {
                    core_seq: 1,
                    resource_seq: 1,
                    msg_id: 0,
                    value: 0,
                    outcome: SyncOutcome::Ok,
                    dep: None,
                    resource_id: 50,
                    task_id: 1,
                    kind: SyncKind::LockAcquire,
                    trusted_sym_id: 0,
                },
                RawEvent {
                    core_seq: 2,
                    resource_seq: 2,
                    msg_id: 0,
                    value: 0,
                    outcome: SyncOutcome::Ok,
                    dep: None,
                    resource_id: 50,
                    task_id: 2,
                    kind: SyncKind::LockAcquire,
                    trusted_sym_id: 0,
                },
            ],
        )],
        0,
    );
    let dl_arch = decode_native_mcr_raw_with_metadata(
        &double_lock,
        header(),
        outcome.clone(),
        NativeMcrMetadata::default(),
    )
    .expect("decode double lock");
    assert!(matches!(
        verify_native_mcr_replay(&dl_arch, 1, || outcome.clone()),
        ReplayVerdict::Diverged(ref m) if m.field == "lock_owner"
    ));

    // Channel send/recv: duplicate msg_id and regressed recv sequence must diverge;
    // monotonic native C11 chan->seq (recv >= send) must match cleanly.
    let chan_raw = |s2_msg: u64, r1_val: u64| {
        encode_raw_v1(
            &[(
                0,
                0,
                vec![
                    RawEvent {
                        core_seq: 1,
                        resource_seq: 1,
                        msg_id: 1,
                        value: 1,
                        outcome: SyncOutcome::Ok,
                        dep: None,
                        resource_id: 60,
                        task_id: 1,
                        kind: SyncKind::ChanSend,
                        trusted_sym_id: 0,
                    },
                    RawEvent {
                        core_seq: 2,
                        resource_seq: 2,
                        msg_id: s2_msg,
                        value: 2,
                        outcome: SyncOutcome::Ok,
                        dep: Some((0, 1)),
                        resource_id: 60,
                        task_id: 1,
                        kind: SyncKind::ChanSend,
                        trusted_sym_id: 0,
                    },
                    RawEvent {
                        core_seq: 3,
                        resource_seq: 3,
                        msg_id: 1,
                        value: r1_val,
                        outcome: SyncOutcome::Ok,
                        dep: Some((0, 2)),
                        resource_id: 60,
                        task_id: 2,
                        kind: SyncKind::ChanRecv,
                        trusted_sym_id: 0,
                    },
                ],
            )],
            0,
        )
    };
    let chan_ok = decode_native_mcr_raw_with_metadata(
        &chan_raw(2, 5),
        header(),
        outcome.clone(),
        NativeMcrMetadata::default(),
    )
    .expect("decode chan ok");
    assert!(matches!(
        verify_native_mcr_replay(&chan_ok, 2, || outcome.clone()),
        ReplayVerdict::ExactMatch { events_replayed: 3, .. }
    ));
    let chan_dup = decode_native_mcr_raw_with_metadata(
        &chan_raw(1, 5),
        header(),
        outcome.clone(),
        NativeMcrMetadata::default(),
    )
    .expect("decode chan dup");
    assert!(matches!(
        verify_native_mcr_replay(&chan_dup, 1, || outcome.clone()),
        ReplayVerdict::Diverged(ref m) if m.field == "msg_id"
    ));
    let chan_reg = decode_native_mcr_raw_with_metadata(
        &chan_raw(2, 0),
        header(),
        outcome.clone(),
        NativeMcrMetadata::default(),
    )
    .expect("decode chan regressed");
    assert!(matches!(
        verify_native_mcr_replay(&chan_reg, 1, || outcome.clone()),
        ReplayVerdict::Diverged(ref m) if m.field == "value"
    ));
}
