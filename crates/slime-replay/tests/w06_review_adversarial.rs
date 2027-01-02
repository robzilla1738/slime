//! Independent blind adversarial tests for `W06` (`slime_replay::privacy`).

use std::collections::BTreeMap;

use slime_mir::{EnumId, FieldDef, Module, StructDef, StructId, Type};
use slime_replay::mini_json::{hex_decode, hex_encode, Json};
use slime_replay::policy::{RecordMode, RecordPolicy};
use slime_replay::privacy::{
    aead_open, aead_seal, base64_decode, base64_encode, base64url_encode,
    capture_crash_snapshot, capture_request_archive, capture_tape, hkdf_sha256, hmac_sha256,
    is_secret_type_name, open_envelope, open_envelope_with_keyring, poly1305_tag,
    purge_expired_dir, sanitize_log_line, scan_bytes_for_leaks, scan_crash_snapshot, scan_log,
    scan_request_archive, scan_tape, seal_envelope, AccessAuditLog, AuditAction, FieldPrivacy,
    NonceGen, PlantedValue, PrivacyError, PrivateShape, RecordingKey, RecordingKind,
    SecretHandling, StandInGenerator, TtlPolicy, TypePrivacySchema, ENVELOPE_MAGIC,
};
use slime_replay::request_run::{DbCell, RequestArchive, RequestEvent, RequestHeader, StagedWrite};
use slime_replay::slimerun::RunEventKind;
use slime_replay::snapshot::{
    encode_snapshot_bin, CowPageHeap, EffectState, ExternalEffectKind, ExternalEffectRequest,
    FileOpenMode, GpuBufferFormat, GpuBufferSnapshot, PortableColumn, PortableFrame,
    PortableSlotEntry, PortableTable, PortableValue, ProgramSnapshot, RebindPolicy,
    RuntimeCounters, SnapshotHeader, SNAPSHOT_PAGE_SIZE,
};
use slime_replay::tape::{DeterminismProfile, Tape, TapeHeader};
use slime_replay::{LogicalHandle, ResourceFamily};
use slime_vm::Value;

fn key(seed: u8) -> RecordingKey {
    RecordingKey::from_bytes([seed; 32])
}

#[test]
fn adv_crypto_rfc_extra_vectors_pass() {
    // RFC 4231 Cases 1, 3, 7.
    assert_eq!(
        hex_encode(&hmac_sha256(&[0x0bu8; 20], b"Hi There")),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
    assert_eq!(
        hex_encode(&hmac_sha256(&[0xaau8; 20], &[0xddu8; 50])),
        "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"
    );
    let m7 = b"This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm.";
    assert_eq!(
        hex_encode(&hmac_sha256(&[0xaau8; 131], m7)),
        "9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2"
    );

    // RFC 5869 Cases 2, 3 + exact 8160-byte limit.
    let ikm2: Vec<u8> = (0x00u8..=0x4fu8).collect();
    let salt2: Vec<u8> = (0x60u8..=0xafu8).collect();
    let info2: Vec<u8> = (0xb0u8..=0xffu8).collect();
    let mut okm2 = [0u8; 82];
    hkdf_sha256(&salt2, &ikm2, &info2, &mut okm2).expect("hkdf case 2");
    assert_eq!(
        hex_encode(&okm2),
        "b11e398dc80327a1c8e7f78c596a49344f012eda2d4efad8a050cc4c19afa97c59045a99cac7827271cb41c65e590e09da3275600c2f09b8367793a9aca3db71cc30c58179ec3e87c14c01d5c1f3434f1d87"
    );
    let mut okm3 = [0u8; 42];
    hkdf_sha256(&[], &[0x0bu8; 22], &[], &mut okm3).expect("hkdf case 3");
    assert_eq!(
        hex_encode(&okm3),
        "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"
    );
    let mut okm_max = vec![0u8; 255 * 32];
    hkdf_sha256(&[], &[0x0bu8; 22], b"max", &mut okm_max).expect("hkdf max");

    // RFC 8439 Appendix A.3 Poly1305 vectors (#1 empty, #3 multi-block).
    let p_key: [u8; 32] = hex_decode("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b")
        .expect("hex")
        .try_into()
        .expect("32 bytes");
    assert_eq!(hex_encode(&poly1305_tag(&p_key, b"")), "0103808afb0db2fd4abff6af4149f51b");
    let a3_key: [u8; 32] = hex_decode("0000000000000000000000000000000036e5f6b5c5e06070f0efca96227a863e")
        .expect("hex")
        .try_into()
        .expect("32 bytes");
    let a3_msg = hex_decode("416e79207375626d697373696f6e20746f20746865204945544620696e74656e6465642062792074686520436f6e7472696275746f7220666f72207075626c69636174696f6e20617320616c6c206f722070617274206f6620616e204945544620496e7465726e65742d4472616674206f722052464320616e6420616e792073746174656d656e74206d6164652077697468696e2074686520636f6e74657874206f6620616e204945544620616374697669747920697320636f6e7369646572656420616e20224945544620436f6e747269627574696f6e222e").expect("hex");
    assert_eq!(hex_encode(&poly1305_tag(&a3_key, &a3_msg)), "36e5f6b5c5e06070f0efca96227a863e");

    // ChaCha20-Poly1305 empty plaintext + empty AAD round-trip + tag/nonce flips.
    let ak = [0x42u8; 32];
    let an = [0x01u8; 12];
    let (ct, tag) = aead_seal(&ak, &an, b"", b"");
    assert!(ct.is_empty());
    assert_eq!(aead_open(&ak, &an, b"", &ct, &tag).expect("open empty"), b"");
    let mut bad_tag = tag;
    bad_tag[15] ^= 0x80;
    assert_eq!(aead_open(&ak, &an, b"", &ct, &bad_tag), Err(PrivacyError::Tampered));
    let mut bad_nonce = an;
    bad_nonce[0] ^= 1;
    assert_eq!(aead_open(&ak, &bad_nonce, b"", &ct, &tag), Err(PrivacyError::Tampered));
}

#[test]
fn adv_base64_rejects_non_canonical_padding() {
    let bad_b64_triple_eq = base64_decode("AAAA===");
    let bad_b64_pad_bits = base64_decode("AB==");
    let bad_b64_pad_bits3 = base64_decode("AAB=");
    let bad_b64_inner_eq = base64_decode("AA=A");
    let bad_b64_short_pad = base64_decode("AA=");
    assert!(
        bad_b64_triple_eq.is_err()
            && bad_b64_pad_bits.is_err()
            && bad_b64_pad_bits3.is_err()
            && bad_b64_inner_eq.is_err()
            && bad_b64_short_pad.is_err(),
        "base64_decode accepted non-canonical inputs: triple_eq={bad_b64_triple_eq:?} pad_bits={bad_b64_pad_bits:?} pad_bits3={bad_b64_pad_bits3:?} inner_eq={bad_b64_inner_eq:?} short_pad={bad_b64_short_pad:?}"
    );
}

#[test]
fn adv_classify_ref_with_lifetime_recognizes_secret() {
    let missed: Vec<&str> = [
        "&'static Secret<String>",
        "&'a mut Key32",
        "& 'a SecretKey32",
    ]
    .into_iter()
    .filter(|t| !is_secret_type_name(t))
    .collect();
    assert!(missed.is_empty(), "is_secret_type_name missed: {missed:?}");
}

#[test]
fn adv_classify_global_secret_not_downgraded_by_struct_rule() {
    let mut schema = TypePrivacySchema::new();
    schema.mark_field_global("pin", FieldPrivacy::Secret).expect("mark global secret");
    let downgrade = schema.mark_field("User", "pin", FieldPrivacy::Public);
    assert!(
        downgrade.is_err()
            || schema.classify(Some("User"), "pin", None, None) == FieldPrivacy::Secret,
        "global Secret field `pin` downgraded to {:?}",
        schema.classify(Some("User"), "pin", None, None)
    );
}

#[test]
fn adv_classify_register_mir_struct_respects_mandatory_deny() {
    let def = StructDef {
        id: StructId(0),
        name: "LoginReq".into(),
        fields: vec![
            FieldDef {
                name: "user".into(),
                ty: Type::I64,
                span: Default::default(),
                default_value: None,
            },
            FieldDef {
                name: "password".into(),
                ty: Type::I64,
                span: Default::default(),
                default_value: None,
            },
        ],
        is_copy: true,
        is_world: false,
        span: Default::default(),
    };
    let mut schema = TypePrivacySchema::new();
    schema.register_mir_struct(&def, &[]).expect("register mir struct");
    let pw_cls = schema
        .mir_struct_by_id(0)
        .expect("struct registered")
        .fields
        .iter()
        .find(|(n, _)| n == "password")
        .map(|(_, c)| c.clone());
    assert_eq!(
        pw_cls,
        Some(FieldPrivacy::Secret),
        "register_mir_struct left mandatory-deny field `password` as {pw_cls:?}"
    );
}

#[test]
fn adv_request_archive_url_field_and_secret_request_id() {
    let k = key(0x33);
    let si = StandInGenerator::from_key(&k).expect("gen");
    let mut schema = TypePrivacySchema::new();
    schema
        .mark_field_global("request_id", FieldPrivacy::Secret)
        .expect("mark request_id secret");

    let secret_tok = "tok_ULTRA_SECRET_URL_VALUE_999";
    let mut arch = RequestArchive::new(RequestHeader::default());
    arch.events.push(RequestEvent {
        seq: 1,
        kind: RunEventKind::RequestStart,
        task_id: 1,
        request_id: "SECRET_REQ_ID_888".into(),
        handle: None,
        monotonic_ns: Some(10),
        span: None,
        callers: Vec::new(),
        payload: Json::obj([
            ("url", Json::s(format!("https://example.com/pay?token={secret_tok}"))),
            ("note", Json::s("ok")),
        ]),
    });

    let mut w_cols = BTreeMap::new();
    w_cols.insert("email".into(), DbCell::Text("alice@secret.example".into()));
    arch.events.push(RequestEvent {
        seq: 2,
        kind: RunEventKind::TxCommitIntent,
        task_id: 1,
        request_id: "SECRET_REQ_ID_888".into(),
        handle: None,
        monotonic_ns: Some(20),
        span: None,
        callers: Vec::new(),
        payload: Json::obj([(
            "writes",
            Json::Arr(vec![StagedWrite {
                table: "users".into(),
                op: "insert".into(),
                pk: "alice@secret.example".into(),
                version: 1,
                cols: w_cols,
            }
            .to_json()]),
        )]),
    });
    schema
        .mark_field("users", "email", FieldPrivacy::Private(PrivateShape::Email))
        .expect("mark users.email");

    let policy = RecordPolicy {
        mode: RecordMode::All,
        ..Default::default()
    };
    let reject = capture_request_archive(&schema, &si, &arch, Some(&policy), SecretHandling::Reject);
    let (clean, _) =
        capture_request_archive(&schema, &si, &arch, Some(&policy), SecretHandling::Redact)
            .expect("redact");
    let leaks = scan_request_archive(
        &clean,
        &[
            PlantedValue::secret("url_tok", secret_tok.as_bytes()),
            PlantedValue::secret("req_id", b"SECRET_REQ_ID_888"),
            PlantedValue::text("pk_email", "alice@secret.example"),
        ],
    );
    let meta_leaks = clean
        .header
        .redacted_fields
        .iter()
        .any(|f| f.contains("SECRET_REQ_ID_888"));
    let write_obj = &clean.events[1].payload.get("writes").expect("writes").as_arr().expect("arr")[0];
    let pk_after = write_obj.get("pk").and_then(Json::as_str).expect("pk");
    let col_after = write_obj.get("cols").expect("cols").get("email").expect("email").get("v").and_then(Json::as_str).expect("v");
    assert!(
        reject.is_err() && leaks.is_empty() && !meta_leaks && pk_after == col_after,
        "reject_is_err={} leaks={leaks:?} meta_leaks={meta_leaks} pk_after={pk_after} col_after={col_after}",
        reject.is_err()
    );
}

#[test]
fn adv_scanner_std_base64_with_underscore_prefix() {
    let secret_plus = "S3cr3t?>>?/+Token!";
    let std_b64 = base64_encode(secret_plus.as_bytes());
    assert!(std_b64.contains('+') || std_b64.contains('/'));
    let mixed = format!("my_tok{std_b64}");
    let hits = scan_bytes_for_leaks(
        mixed.as_bytes(),
        &[PlantedValue::secret("p", secret_plus.as_bytes())],
    );
    assert!(!hits.is_empty(), "missed std Base64 `{std_b64}` prefixed by `my_tok`");
}

#[test]
fn adv_scanner_json_backslash_n_only_escape() {
    let multiline = "firstLine\nSECRET_LINE_2";
    let json_nl = b"{\"msg\":\"firstLine\\nSECRET_LINE_2\"}";
    let hits = scan_bytes_for_leaks(json_nl, &[PlantedValue::text("ml", multiline)]);
    assert!(!hits.is_empty(), "missed JSON \\n-only escape");
}

#[test]
fn adv_scanner_secret_separator_stripped_ssn() {
    let hits = scan_bytes_for_leaks(
        b"ssn=123456789",
        &[PlantedValue::secret("ssn", b"123-45-6789")],
    );
    assert!(!hits.is_empty(), "missed separator-stripped PlantedValue::Secret");
}

#[test]
fn adv_scanner_double_and_triple_percent_and_surrogate_and_b64url() {
    let pct_src = "Jörg!";
    let twice = "J%C3%B6rg%21".replace('%', "%25");
    let thrice = twice.replace('%', "%25");
    let h_double = !scan_bytes_for_leaks(twice.as_bytes(), &[PlantedValue::text("pct", pct_src)]).is_empty();
    let h_triple = !scan_bytes_for_leaks(thrice.as_bytes(), &[PlantedValue::text("pct", pct_src)]).is_empty();
    let h_emoji = !scan_bytes_for_leaks(
        b"{\"v\":\"key_\\uD83D\\uDD11_end\"}",
        &[PlantedValue::text("em", "key_🔑_end")],
    )
    .is_empty();
    let b64u = format!("tok={}", base64url_encode("Jörg??>>!!".as_bytes(), false));
    let h_b64u = !scan_bytes_for_leaks(b64u.as_bytes(), &[PlantedValue::text("u", "Jörg??>>!!")]).is_empty();
    assert!(
        h_double && h_triple && h_emoji && h_b64u,
        "double_pct={h_double} triple_pct={h_triple} surrogate={h_emoji} b64url_eq={h_b64u}"
    );
}

fn build_rich_snapshot() -> (TypePrivacySchema, ProgramSnapshot, &'static [u8], &'static [u8]) {
    let mut schema = TypePrivacySchema::new();
    let sid = StructId(0);
    let def = StructDef {
        id: sid,
        name: "Acct".into(),
        fields: vec![FieldDef {
            name: "pin".into(),
            ty: Type::I64,
            span: Default::default(),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: Default::default(),
    };
    schema
        .register_mir_struct(&def, &[("pin", FieldPrivacy::Secret)])
        .expect("reg");

    let mut heap = CowPageHeap::zeroed(SNAPSHOT_PAGE_SIZE * 2).expect("heap");
    let cross_secret: &'static [u8] = b"SNAP_CROSS_PAGE_SECRET_777";
    let mut two_pages = vec![0u8; SNAPSHOT_PAGE_SIZE * 2];
    two_pages[SNAPSHOT_PAGE_SIZE - 8..SNAPSHOT_PAGE_SIZE - 8 + cross_secret.len()]
        .copy_from_slice(cross_secret);
    heap.write(0, &two_pages).expect("write");

    let gpu_secret: &'static [u8] = b"GPU_SECRET_PAYLOAD_999";
    let mut gpu_bytes = vec![0u8; 64];
    gpu_bytes[..gpu_secret.len()].copy_from_slice(gpu_secret);
    let gpu = GpuBufferSnapshot::from_bytes(1, 64, 1, GpuBufferFormat::Bytes, 0, &gpu_bytes, None)
        .expect("gpu");

    let snap = ProgramSnapshot {
        header: SnapshotHeader::portable_default([1; 32], [2; 32], 1),
        counters: RuntimeCounters::default(),
        heap: heap.snapshot_full(Vec::new(), true),
        tables: vec![PortableTable {
            table_id: 1,
            arena_id: 0,
            struct_id: Some(0),
            col_names: vec!["pin".into()],
            columns: vec![PortableColumn::I64(vec![1122334455])],
            slots: vec![PortableSlotEntry {
                gen: 1,
                dense_idx: 0,
                alive: true,
                exhausted: false,
            }],
            dense_to_slot: vec![0],
            free_list: Vec::new(),
            capacity: 1,
            alloc_events: 0,
            frozen: None,
        }],
        globals: vec![PortableValue::I64(6677889900)],
        frames: vec![PortableFrame {
            func_id: 0,
            invocation: 1,
            span_file: 0,
            span_start: 0,
            span_end: 0,
            locals: vec![Some(PortableValue::I64(2233445566))],
            block: 0,
            stmt_idx: 0,
            dst: None,
            ret_block: 0,
            is_boundary: false,
        }],
        temp_cells: BTreeMap::new(),
        heap_cells: BTreeMap::new(),
        shared_cells: BTreeMap::new(),
        borrowed_fat_refs: BTreeMap::new(),
        fat_cell_vtables: BTreeMap::new(),
        atomics: BTreeMap::new(),
        chans: BTreeMap::new(),
        typed_handles: Default::default(),
        locks: BTreeMap::new(),
        task_scopes: BTreeMap::new(),
        scheduler: None,
        gpu_buffers: vec![gpu],
        effects: vec![
            ExternalEffectRequest {
                logical_handle: LogicalHandle::new(1, 1).expect("handle"),
                family: ResourceFamily::NetConn,
                kind: ExternalEffectKind::HttpRequest {
                    method: "GET".into(),
                    target: "/api?token=SNAP_HTTP_TOKEN_555".into(),
                    request_id: 1,
                    headers_sha256: [0; 32],
                },
                idempotency_key: "SNAP_IDEM_SECRET_333".into(),
                state: EffectState::Open,
                rebind_policy: RebindPolicy::ReplayFromReceipt,
            },
            ExternalEffectRequest {
                logical_handle: LogicalHandle::new(2, 1).expect("handle"),
                family: ResourceFamily::File,
                kind: ExternalEffectKind::File {
                    path_key: "/etc/secret?token=FILE_TOKEN_444".into(),
                    mode: FileOpenMode::Read,
                    cursor: 0,
                    content_sha256: None,
                },
                idempotency_key: "ok".into(),
                state: EffectState::Open,
                rebind_policy: RebindPolicy::ReplayFromReceipt,
            },
        ],
        stdout: "token=SNAP_STDOUT_TOKEN_222".into(),
    };
    (schema, snap, cross_secret, gpu_secret)
}

#[test]
fn adv_scan_crash_snapshot_misses_non_heap_fields() {
    let (_schema, snap, _cross, gpu_secret) = build_rich_snapshot();
    let checks = [
        ("table_pin", PlantedValue::int("table_pin", 1122334455)),
        ("global", PlantedValue::int("global", 6677889900)),
        ("frame_local", PlantedValue::int("frame_local", 2233445566)),
        ("http_tok", PlantedValue::secret("http_tok", b"SNAP_HTTP_TOKEN_555")),
        ("idem", PlantedValue::secret("idem", b"SNAP_IDEM_SECRET_333")),
        ("file_tok", PlantedValue::secret("file_tok", b"FILE_TOKEN_444")),
        ("stdout_tok", PlantedValue::secret("stdout_tok", b"SNAP_STDOUT_TOKEN_222")),
        ("gpu_buf", PlantedValue::secret("gpu_buf", gpu_secret)),
    ];
    let missed: Vec<&str> = checks
        .iter()
        .filter(|(_, pv)| scan_crash_snapshot(&snap, std::slice::from_ref(pv)).is_empty())
        .map(|(n, _)| *n)
        .collect();
    assert!(missed.is_empty(), "scan_crash_snapshot missed: {missed:?}");
}

#[test]
fn adv_capture_crash_snapshot_leaks_policy_effects_stdout_and_gpu() {
    let k = key(0x55);
    let si = StandInGenerator::from_key(&k).expect("gen");
    let (schema, snap, cross_secret, gpu_secret) = build_rich_snapshot();
    let (clean_snap, _) = capture_crash_snapshot(
        &schema,
        &si,
        &snap,
        &[],
        &[],
        &[cross_secret, gpu_secret],
        SecretHandling::Redact,
    )
    .expect("capture");
    let clean_bin = encode_snapshot_bin(&clean_snap).expect("encode clean");
    let post_leaks = scan_bytes_for_leaks(
        &clean_bin,
        &[
            PlantedValue::secret("http_tok", b"SNAP_HTTP_TOKEN_555"),
            PlantedValue::secret("file_tok", b"FILE_TOKEN_444"),
            PlantedValue::secret("stdout_tok", b"SNAP_STDOUT_TOKEN_222"),
            PlantedValue::secret("gpu_buf", gpu_secret),
            PlantedValue::secret("cross", cross_secret),
        ],
    );
    let cross_bin_raw = scan_bytes_for_leaks(
        &encode_snapshot_bin(&snap).expect("encode raw"),
        &[PlantedValue::secret("cross", cross_secret)],
    );
    assert!(
        post_leaks.is_empty() && !cross_bin_raw.is_empty(),
        "post_leaks={post_leaks:?} raw_cross_bin_detected={}",
        !cross_bin_raw.is_empty()
    );
}

#[test]
fn adv_capture_crash_snapshot_module_contains_secrets_under_redact() {
    let k = key(0x56);
    let si = StandInGenerator::from_key(&k).expect("gen");
    let (mut schema, snap, _, _) = build_rich_snapshot();
    let mut mod_sec = Module::new("sec");
    mod_sec.contains_secrets = true;
    schema.register_mir_module(&mod_sec);
    let (clean_snap, _) =
        capture_crash_snapshot(&schema, &si, &snap, &[], &[], &[], SecretHandling::Redact)
            .expect("redact");
    let clean_bin = encode_snapshot_bin(&clean_snap).expect("encode");
    let leaked_global =
        !scan_bytes_for_leaks(&clean_bin, &[PlantedValue::int("g", 6677889900)]).is_empty();
    assert!(
        !leaked_global,
        "capture_crash_snapshot(Redact) with module_contains_secrets left globals unredacted"
    );
}

#[test]
fn adv_capture_tape_enum_secret_and_module_contains_secrets() {
    let k = key(0x66);
    let si = StandInGenerator::from_key(&k).expect("gen");
    let mut schema = TypePrivacySchema::new();
    let sid = StructId(0);
    let def = StructDef {
        id: sid,
        name: "Cred".into(),
        fields: vec![FieldDef {
            name: "pin".into(),
            ty: Type::I64,
            span: Default::default(),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: Default::default(),
    };
    schema
        .register_mir_struct(&def, &[("pin", FieldPrivacy::Secret)])
        .expect("reg");
    let tape = Tape::new(
        TapeHeader {
            profile: DeterminismProfile::Portable,
            ..TapeHeader::default()
        },
        vec![Value::Enum {
            id: EnumId(0),
            variant: 1,
            payload: vec![Value::Struct {
                id: sid,
                fields: vec![Value::I64(88776655)],
            }],
        }],
    )
    .expect("tape");
    let reject_ok = capture_tape(&schema, &si, &tape, SecretHandling::Reject).is_err();
    let (redacted, _) = capture_tape(&schema, &si, &tape, SecretHandling::Redact).expect("redact");
    let redact_clean = scan_tape(&redacted, &[PlantedValue::int("pin", 88776655)]).is_empty();

    let mut mod_sec = Module::new("sec");
    mod_sec.contains_secrets = true;
    let mut sec_schema = TypePrivacySchema::new();
    sec_schema.register_mir_module(&mod_sec);
    let tape2 = Tape::new(
        TapeHeader {
            profile: DeterminismProfile::Portable,
            ..TapeHeader::default()
        },
        vec![Value::Enum {
            id: EnumId(0),
            variant: 0,
            payload: vec![Value::I64(135792468)],
        }],
    )
    .expect("tape2");
    let (redacted2, _) =
        capture_tape(&sec_schema, &si, &tape2, SecretHandling::Redact).expect("redact2");
    let mod_enum_clean = scan_tape(&redacted2, &[PlantedValue::int("e", 135792468)]).is_empty();
    assert!(
        reject_ok && redact_clean && mod_enum_clean,
        "enum_reject={reject_ok} enum_redact_clean={redact_clean} mod_enum_clean={mod_enum_clean}"
    );
}

#[test]
fn adv_sanitize_log_line_bypasses() {
    let k = key(0x77);
    let si = StandInGenerator::from_key(&k).expect("gen");
    let mut schema = TypePrivacySchema::new();
    schema
        .mark_field_global("full_name", FieldPrivacy::Private(PrivateShape::Name))
        .expect("mark full_name");
    let policy = RecordPolicy {
        mode: RecordMode::All,
        ..Default::default()
    };

    let cases = [
        (
            "url_token_eq",
            "url=https://example.com/pay?email=alice@corp.com&token=SECRET_URL_TOK_99",
            vec![PlantedValue::secret("t", b"SECRET_URL_TOK_99")],
        ),
        (
            "cookie_semicolon",
            "Cookie: session=SECRET_COOKIE_XYZ; theme=dark",
            vec![PlantedValue::secret("c", b"SECRET_COOKIE_XYZ")],
        ),
        (
            "digest_auth",
            "Authorization: Digest username=\"bob\", response=\"SECRET_DIGEST_RESP\"",
            vec![PlantedValue::secret("d", b"SECRET_DIGEST_RESP")],
        ),
        (
            "quoted_private_name",
            "full_name=\"Alice Johnson\" status=200",
            vec![PlantedValue::text("n", "Johnson")],
        ),
        (
            "tab_separated_token",
            "level=info\ttoken=SECRET_TAB_TOK_99",
            vec![PlantedValue::secret("tb", b"SECRET_TAB_TOK_99")],
        ),
    ];
    let mut leaked = Vec::new();
    for (name, line, planted) in cases {
        let (clean, _) = sanitize_log_line(
            &schema,
            &si,
            Some(&policy),
            line,
            &[],
            SecretHandling::Redact,
        )
        .expect("sanitize");
        if !scan_log(&clean, &planted).is_empty() {
            leaked.push((name, clean));
        }
    }
    assert!(leaked.is_empty(), "sanitize_log_line leaked: {leaked:?}");
}

#[test]
fn adv_envelope_keyring_missing_actor_audit() {
    let mut log = AccessAuditLog::in_memory();
    let k1 = key(0x91);
    let mut ng = NonceGen::new(77);
    let env = seal_envelope(
        b"payload",
        RecordingKind::RequestArchive,
        &k1,
        ng.next_nonce().expect("nonce"),
        TtlPolicy::new(100, 500).expect("ttl"),
        "rec_kr",
        b"ctx",
        "alice",
        "audit_test",
        &mut log,
    )
    .expect("seal");
    let before = log.entries().len();
    let res = open_envelope_with_keyring(&env, std::slice::from_ref(&k1), 200, "", "audit_test", &mut log);
    let logged = log.entries().get(before).map(|e| e.action);
    let before2 = log.entries().len();
    let res_absent = open_envelope_with_keyring(&env, &[], 200, "", "audit_test", &mut log);
    let logged_absent = log.entries().get(before2).map(|e| e.action);
    assert!(
        matches!(res, Err(PrivacyError::MissingAuditIdentity("actor")))
            && logged == Some(AuditAction::OpenUnauthorized)
            && matches!(res_absent, Err(PrivacyError::MissingAuditIdentity("actor")))
            && logged_absent == Some(AuditAction::OpenUnauthorized),
        "res={res:?} logged={logged:?} res_absent={res_absent:?} logged_absent={logged_absent:?}"
    );
}

#[test]
fn adv_envelope_purge_corrupt_and_symlink() {
    let tmp = std::env::temp_dir().join(format!("slime_w06_adv_p_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("mkdir");
    let mut log = AccessAuditLog::in_memory();
    let k1 = key(0x92);
    let mut ng = NonceGen::new(78);
    let env = seal_envelope(
        b"payload-purge",
        RecordingKind::RequestArchive,
        &k1,
        ng.next_nonce().expect("nonce"),
        TtlPolicy::new(100, 500).expect("ttl"),
        "rec_p",
        b"ctx",
        "alice",
        "audit_test",
        &mut log,
    )
    .expect("seal");

    let p_dir = tmp.join("purge");
    std::fs::create_dir_all(&p_dir).expect("mkdir purge");
    let p_corrupt = p_dir.join("a_corrupt.slmenc");
    let p_expired = p_dir.join("z_expired.slmenc");
    std::fs::write(&p_corrupt, ENVELOPE_MAGIC).expect("write corrupt");
    std::fs::write(&p_expired, &env).expect("write expired");
    let purge_res = purge_expired_dir(&p_dir, 999, "janitor", &mut log);

    #[cfg(unix)]
    let sym_purge_res = {
        let ext_dir = tmp.join("external_directory_with_long_name_for_symlink_target_check");
        let sym_dir = tmp.join("sym_purge");
        std::fs::create_dir_all(&ext_dir).expect("mkdir ext");
        std::fs::create_dir_all(&sym_dir).expect("mkdir sym");
        let ext_file = ext_dir.join("target_recording_file.slmenc");
        std::fs::write(&ext_file, &env).expect("write ext");
        std::os::unix::fs::symlink(&ext_file, sym_dir.join("link.slmenc")).expect("symlink");
        let sr = purge_expired_dir(&sym_dir, 999, "janitor", &mut log).expect("sym purge");
        (std::fs::read(&ext_file).expect("read ext") == env, sr.skipped_symlinks.len())
    };
    #[cfg(not(unix))]
    let sym_purge_res = (true, 1usize);

    let expired_exists = p_expired.exists();
    let _ = std::fs::remove_dir_all(&tmp);
    let skipped_corrupt = purge_res.as_ref().map(|r| r.skipped_corrupt.len()).unwrap_or(0);
    assert!(
        purge_res.is_ok()
            && skipped_corrupt == 1
            && !expired_exists
            && sym_purge_res.0
            && sym_purge_res.1 == 1,
        "purge_res={purge_res:?} skipped_corrupt={skipped_corrupt} expired_exists={expired_exists} sym_target_intact={} skipped_symlinks={}",
        sym_purge_res.0,
        sym_purge_res.1
    );
}

#[test]
fn adv_envelope_tamper_and_audit_chain_pass() {
    let tmp = std::env::temp_dir().join(format!("slime_w06_adv_a_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("mkdir");
    let mut log = AccessAuditLog::in_memory();
    let k1 = key(0x93);
    let mut ng = NonceGen::new(79);
    let env = seal_envelope(
        b"payload-audit",
        RecordingKind::RequestArchive,
        &k1,
        ng.next_nonce().expect("nonce"),
        TtlPolicy::new(100, 500).expect("ttl"),
        "rec_a",
        b"ctx",
        "alice",
        "audit_test",
        &mut log,
    )
    .expect("seal");

    let mut bad_down = env.clone();
    bad_down[40..48].copy_from_slice(&150u64.to_le_bytes());
    assert!(open_envelope(&bad_down, &k1, 200, "eve", "tamper", &mut log).is_err());

    let mut bad_kind = env.clone();
    bad_kind[48] = RecordingKind::Log as u8;
    assert_eq!(open_envelope(&bad_kind, &k1, 200, "eve", "tamper", &mut log), Err(PrivacyError::Tampered));

    let mut bad_ver = env.clone();
    bad_ver[8] = 2;
    assert!(matches!(open_envelope(&bad_ver, &k1, 200, "eve", "tamper", &mut log), Err(PrivacyError::InvalidEnvelope(_))));

    let mut lf = AccessAuditLog::open_file(tmp.join("a.jsonl")).expect("open");
    lf.record(1, "alice", "p1", "r1", "0000000000000000", AuditAction::Seal).expect("r1");
    lf.record(2, "bob", "p2", "r1", "0000000000000000", AuditAction::OpenOk).expect("r2");
    assert!(lf.record(3, "mallory\nfake", "p3", "r1", "0000000000000000", AuditAction::OpenOk).is_err());
    let lines: Vec<String> = lf.to_jsonl().lines().map(str::to_owned).collect();
    let sp = tmp.join("swap.jsonl");
    std::fs::write(&sp, format!("{}\n{}\n", lines[1], lines[0])).expect("write");
    assert!(matches!(AccessAuditLog::open_file(&sp), Err(PrivacyError::AuditIntegrity(_))));
    let hp = tmp.join("hd.jsonl");
    std::fs::write(&hp, format!("{}\n", lines[1])).expect("write");
    assert!(matches!(AccessAuditLog::open_file(&hp), Err(PrivacyError::AuditIntegrity(_))));
    let _ = std::fs::remove_dir_all(&tmp);
}
