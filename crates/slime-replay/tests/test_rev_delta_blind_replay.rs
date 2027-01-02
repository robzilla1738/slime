//! Blind independent adversarial tests for `wave2b-cli-cluster` W01 (`SLMMCRR1`).

use slime_replay::multicore::{
    decode_native_mcr_raw_with_metadata, parse_trusted_symbols_sidecar, verify_native_mcr_replay,
    CoreStream, CoverageState, MulticoreArchive, MulticoreHeader, NativeMcrMetadata,
    ReplayVerdict, RunOutcome, SyncEvent, SyncKind, SyncOutcome, TrustedSyncManifest,
    SLMMCR01_VERSION, SLMMCRR1_MAGIC, SLMMCRR1_VERSION,
};
use slime_replay::ReplayFidelity;

fn base_header() -> MulticoreHeader {
    MulticoreHeader {
        version: SLMMCR01_VERSION,
        build_sha256: [1; 32],
        iface_sha256: [2; 32],
        target_triple: "arm64-apple-darwin".to_owned(),
        seed: 42,
        recorded_cores: 1,
        fidelity: ReplayFidelity::Exact,
        coverage: CoverageState::Complete,
    }
}

#[allow(clippy::too_many_arguments)]
fn ev(
    core_id: u32,
    core_seq: u64,
    resource_id: u32,
    resource_seq: u64,
    task_id: u32,
    kind: SyncKind,
    outcome: SyncOutcome,
    msg_id: u64,
    value: u64,
    dep: Option<(u32, u64)>,
    trusted_sym_id: u32,
) -> SyncEvent {
    SyncEvent {
        core_id,
        core_seq,
        resource_seq,
        task_id,
        resource_id,
        kind,
        outcome,
        msg_id,
        value,
        dep_core: dep.map(|p| p.0),
        dep_seq: dep.map(|p| p.1),
        trusted_sym_id,
    }
}

fn encode_raw_mcr(streams: &[(u32, u64, &[SyncEvent])], dropped_overflow: u64) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(SLMMCRR1_MAGIC);
    b.extend_from_slice(&SLMMCRR1_VERSION.to_le_bytes());
    b.extend_from_slice(&(streams.len() as u32).to_le_bytes());
    b.extend_from_slice(&dropped_overflow.to_le_bytes());
    for &(core_id, dropped, events) in streams {
        b.extend_from_slice(&core_id.to_le_bytes());
        b.extend_from_slice(&dropped.to_le_bytes());
        b.extend_from_slice(&(events.len() as u32).to_le_bytes());
        for e in events {
            let (tag, odata) = e.outcome.encode_parts();
            let has_dep = u32::from(e.dep_core.is_some());
            let meta = (e.trusted_sym_id & 0xffff)
                | ((e.kind as u32) << 16)
                | ((u32::from(tag) & 0x7f) << 24)
                | (has_dep << 31);
            b.extend_from_slice(&e.core_seq.to_le_bytes());
            b.extend_from_slice(&e.resource_seq.to_le_bytes());
            b.extend_from_slice(&e.msg_id.to_le_bytes());
            b.extend_from_slice(&e.value.to_le_bytes());
            b.extend_from_slice(&odata.to_le_bytes());
            b.extend_from_slice(&e.dep_seq.unwrap_or(0).to_le_bytes());
            b.extend_from_slice(&e.dep_core.unwrap_or(0).to_le_bytes());
            b.extend_from_slice(&e.resource_id.to_le_bytes());
            b.extend_from_slice(&e.task_id.to_le_bytes());
            b.extend_from_slice(&meta.to_le_bytes());
        }
    }
    b
}

#[test]
fn blind_w01_syms_sidecar_strict_rejections() {
    assert_eq!(parse_trusted_symbols_sidecar("").expect("empty"), Vec::<String>::new());
    assert_eq!(
        parse_trusted_symbols_sidecar("alpha\nbeta\n").expect("valid"),
        vec!["alpha".to_owned(), "beta".to_owned()]
    );
    assert!(parse_trusted_symbols_sidecar("\n").is_err(), "single newline must fail");
    assert!(parse_trusted_symbols_sidecar("a\n\nb\n").is_err(), "empty line must fail");
    assert!(parse_trusted_symbols_sidecar("a\r\nb\n").is_err(), "CR must fail");
    assert!(parse_trusted_symbols_sidecar("a\0b\n").is_err(), "NUL must fail");
    assert!(parse_trusted_symbols_sidecar("a\na\n").is_err(), "duplicate must fail");
    let big: String = (0..65536).map(|i| format!("s{i}\n")).collect();
    assert!(parse_trusted_symbols_sidecar(&big).is_err(), ">65535 syms must fail");
}

#[test]
fn blind_w01_raw_mcr_trailing_and_sync_violations() {
    // Trailing byte rejected
    let ok_ev = [ev(0, 1, 10, 1, 1, SyncKind::LockAcquire, SyncOutcome::Ok, 0, 0, None, 0)];
    let mut raw = encode_raw_mcr(&[(0, 0, &ok_ev)], 0);
    raw.push(0x42);
    assert!(decode_native_mcr_raw_with_metadata(&raw, base_header(), RunOutcome::new(vec![], vec![], None), NativeMcrMetadata::default()).is_err());

    let run_check = |events: Vec<SyncEvent>| -> ReplayVerdict {
        let arch = MulticoreArchive {
            header: base_header(),
            core_streams: vec![CoreStream { core_id: 0, events, dropped_events: 0 }],
            trusted_symbols: Vec::new(),
            trusted_manifest: TrustedSyncManifest::default(),
            external_inputs: Vec::new(),
            expected_outcome: RunOutcome::new(vec![], vec![], None),
        };
        verify_native_mcr_replay(&arch, 2, || RunOutcome::new(vec![], vec![], None))
    };

    // Double lock acquire
    assert!(matches!(
        run_check(vec![
            ev(0, 1, 10, 1, 1, SyncKind::LockAcquire, SyncOutcome::Ok, 0, 0, None, 0),
            ev(0, 2, 10, 2, 2, SyncKind::LockAcquire, SyncOutcome::Ok, 0, 0, None, 0),
        ]),
        ReplayVerdict::Diverged(_)
    ));

    // Unlock by wrong task
    assert!(matches!(
        run_check(vec![
            ev(0, 1, 10, 1, 1, SyncKind::LockAcquire, SyncOutcome::Ok, 0, 0, None, 0),
            ev(0, 2, 10, 2, 2, SyncKind::LockRelease, SyncOutcome::Ok, 0, 0, None, 0),
        ]),
        ReplayVerdict::Diverged(_)
    ));

    // Duplicate msg_id
    assert!(matches!(
        run_check(vec![
            ev(0, 1, 20, 1, 1, SyncKind::ChanSend, SyncOutcome::Ok, 7, 1, None, 0),
            ev(0, 2, 20, 2, 1, SyncKind::ChanSend, SyncOutcome::Ok, 7, 2, None, 0),
        ]),
        ReplayVerdict::Diverged(_)
    ));

    // Recv value < send value
    assert!(matches!(
        run_check(vec![
            ev(0, 1, 20, 1, 1, SyncKind::ChanSend, SyncOutcome::Ok, 9, 5, None, 0),
            ev(0, 2, 20, 2, 2, SyncKind::ChanRecv, SyncOutcome::Ok, 9, 4, None, 0),
        ]),
        ReplayVerdict::Diverged(_)
    ));

    // Send after close
    assert!(matches!(
        run_check(vec![
            ev(0, 1, 20, 1, 1, SyncKind::ChanClose, SyncOutcome::Ok, 0, 0, None, 0),
            ev(0, 2, 20, 2, 1, SyncKind::ChanSend, SyncOutcome::Ok, 11, 1, None, 0),
        ]),
        ReplayVerdict::Diverged(_)
    ));

    // Non-monotonic clock
    assert!(matches!(
        run_check(vec![
            ev(0, 1, 30, 1, 1, SyncKind::ClockRead, SyncOutcome::Ok, 0, 200, None, 0),
            ev(0, 2, 30, 2, 1, SyncKind::ClockRead, SyncOutcome::Ok, 0, 199, None, 0),
        ]),
        ReplayVerdict::Diverged(_)
    ));

    // Atomic load mismatch
    assert!(matches!(
        run_check(vec![
            ev(0, 1, 40, 1, 1, SyncKind::AtomicStore, SyncOutcome::Ok, 0, 123, None, 0),
            ev(0, 2, 40, 2, 1, SyncKind::AtomicLoad, SyncOutcome::Ok, 0, 456, None, 0),
        ]),
        ReplayVerdict::Diverged(_)
    ));

    // Barrier regression
    assert!(matches!(
        run_check(vec![
            ev(0, 1, 50, 1, 1, SyncKind::Barrier, SyncOutcome::Ok, 0, 2, None, 0),
            ev(0, 2, 50, 2, 1, SyncKind::Barrier, SyncOutcome::Ok, 0, 1, None, 0),
        ]),
        ReplayVerdict::Diverged(_)
    ));

    // ChanRecv referencing unsent msg_id with dep_core=None (suspect hole!)
    let unsent = run_check(vec![
        ev(0, 1, 20, 1, 2, SyncKind::ChanRecv, SyncOutcome::Ok, 999, 1, None, 0),
    ]);
    assert!(
        matches!(unsent, ReplayVerdict::Diverged(_)),
        "ChanRecv with unsent msg_id=999 and dep_core=None must diverge, got: {unsent:?}"
    );
}

#[test]
fn blind_w01_valid_sequence_and_stdout_divergence() {
    let events = vec![
        ev(0, 1, 10, 1, 1, SyncKind::LockAcquire, SyncOutcome::Ok, 0, 0, None, 0),
        ev(0, 2, 20, 1, 1, SyncKind::ChanSend, SyncOutcome::Ok, 1, 10, None, 0),
        ev(0, 3, 20, 2, 1, SyncKind::ChanRecv, SyncOutcome::Ok, 1, 10, None, 0),
        ev(0, 4, 10, 2, 1, SyncKind::LockRelease, SyncOutcome::Ok, 0, 0, None, 0),
    ];
    let arch = MulticoreArchive {
        header: base_header(),
        core_streams: vec![CoreStream { core_id: 0, events, dropped_events: 0 }],
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome: RunOutcome::new(vec![], b"good".to_vec(), None),
    };
    assert!(matches!(
        verify_native_mcr_replay(&arch, 1, || RunOutcome::new(vec![], b"good".to_vec(), None)),
        ReplayVerdict::ExactMatch { .. }
    ));
    assert!(matches!(
        verify_native_mcr_replay(&arch, 1, || RunOutcome::new(vec![], b"bad".to_vec(), None)),
        ReplayVerdict::Diverged(_)
    ));
}
