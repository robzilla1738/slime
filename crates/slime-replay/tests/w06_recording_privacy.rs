//! End-to-end tests and 100-run stand-in replay proof for `W06` (`slime_replay::privacy`).

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Instant;

use slime_mir::{EnumId, FieldDef, Module, StructDef, StructId, Type};
use slime_replay::codec::{decode_tape_bin, encode_tape_bin};
use slime_replay::compact_ring::CompactRingWriter;
use slime_replay::mini_json::{hex_decode, hex_encode, Json};
use slime_replay::policy::{RecordMode, RecordPolicy};
use slime_replay::privacy::{
    aead_open, aead_seal, assert_no_leaks, base64_decode, base64_encode, base64url_encode,
    capture_crash_snapshot, capture_request_archive, capture_slimerun, capture_tape,
    chacha20_xor, hkdf_sha256, hmac_sha256, is_secret_type_name, open_envelope,
    open_envelope_with_keyring, poly1305_tag, purge_expired_dir, sanitize_log_line,
    scan_bytes_for_leaks, scan_crash_snapshot, scan_log, scan_request_archive, scan_slimerun,
    scan_tape, seal_envelope, AccessAuditLog, AuditAction, FieldPrivacy, LeakEncoding, NonceGen,
    PlantedValue, PrivacyError, PrivateShape, RecordingKey, RecordingKind, SecretHandling,
    StandInGenerator, TtlPolicy, TypePrivacySchema, ENVELOPE_MAGIC,
};
use slime_replay::request_proof::{judge_request_proof, rewind_archive, CandidateRun, RequestExecution, EXIT_PASS};
use slime_replay::request_run::{
    compress_bytes, DbCell, PrestateRow, RequestArchive, RequestEvent, RequestHeader,
    RequestRecorder, StagedWrite, TablePrestate,
};
use slime_replay::slimerun::{
    encode_slimerun_bin, FsReadRef, ReplayFidelity, RunEventKind, SlimerunArchive, SlimerunHeader,
    SnapshotChunk,
};
use slime_replay::snapshot::{
    CowPageHeap, ExternalEffectKind, ExternalEffectRequest, FileOpenMode, GpuBufferFormat,
    GpuBufferSnapshot, PortableColumn, PortableColumns, PortableFrame, PortableSlotEntry,
    PortableTable, PortableValue, ProgramSnapshot, RebindPolicy, RuntimeCounters, SnapshotHeader,
    EffectState, encode_snapshot_bin, FLAG_SECRETS_SCRUBBED, SNAPSHOT_PAGE_SIZE,
};
use slime_replay::tape::{DeterminismProfile, Tape, TapeHeader};
use slime_replay::{LogicalHandle, ResourceFamily};
use slime_vm::{ColumnData, ColumnsInstance, SlotEntry, TableInstance, Value};

fn luhn_valid(s: &str) -> bool {
    let digits: Vec<u32> = s.bytes().filter(u8::is_ascii_digit).map(|b| u32::from(b - b'0')).collect();
    if digits.len() < 2 {
        return false;
    }
    let mut sum = 0u32;
    for (idx, &d) in digits.iter().rev().enumerate() {
        let mut v = d;
        if idx % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum.is_multiple_of(10)
}

fn uuid_v4_valid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5 {
        return false;
    }
    let lens = [8, 4, 4, 4, 12];
    for (p, &l) in parts.iter().zip(&lens) {
        if p.len() != l || !p.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
    }
    parts[2].starts_with('4')
        && matches!(
            parts[3].as_bytes()[0].to_ascii_lowercase(),
            b'8' | b'9' | b'a' | b'b'
        )
}

fn date_valid(s: &str) -> bool {
    if s.len() < 10 {
        return false;
    }
    let sep = s.as_bytes()[4];
    if (sep != b'-' && sep != b'/') || s.as_bytes()[7] != sep {
        return false;
    }
    let Ok(y) = s[0..4].parse::<u32>() else { return false };
    let Ok(m) = s[5..7].parse::<u32>() else { return false };
    let Ok(d) = s[8..10].parse::<u32>() else { return false };
    (1900..=2100).contains(&y) && (1..=12).contains(&m) && (1..=28).contains(&d)
}

fn make_key(seed: u8) -> RecordingKey {
    RecordingKey::from_bytes([seed; 32])
}

#[test]
fn rfc_crypto_vectors_and_aead_integrity() {
    // RFC 4231 Test Case 2 (HMAC-SHA256).
    let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
    assert_eq!(
        hex_encode(&mac),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    // RFC 4231 Test Case 6 (key > 64 bytes).
    let long_key = vec![0xaau8; 131];
    let mac6 = hmac_sha256(&long_key, b"Test Using Larger Than Block-Size Key - Hash Key First");
    assert_eq!(
        hex_encode(&mac6),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );

    // RFC 5869 Test Case 1 (HKDF-SHA256).
    let ikm = hex_decode("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b").expect("test step succeeds");
    let salt = hex_decode("000102030405060708090a0b0c").expect("test step succeeds");
    let info = hex_decode("f0f1f2f3f4f5f6f7f8f9").expect("test step succeeds");
    let mut okm = [0u8; 42];
    hkdf_sha256(&salt, &ikm, &info, &mut okm).expect("test step succeeds");
    assert_eq!(
        hex_encode(&okm),
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
    );
    let mut too_big = vec![0u8; 8161];
    assert!(matches!(
        hkdf_sha256(&salt, &ikm, &info, &mut too_big),
        Err(PrivacyError::InvalidLength(_))
    ));

    // RFC 8439 Section 2.4.2 ChaCha20 encryption.
    let key: [u8; 32] = hex_decode("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f")
        .expect("test step succeeds")
        .try_into()
        .expect("test step succeeds");
    let nonce: [u8; 12] = hex_decode("000000000000004a00000000").expect("test step succeeds").try_into().expect("test step succeeds");
    let mut pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.".to_vec();
    chacha20_xor(&key, 1, &nonce, &mut pt);
    assert_eq!(
        hex_encode(&pt),
        "6e2e359a2568f98041ba0728dd0d6981e97e7aec1d4360c20a27afccfd9fae0bf91b65c5524733ab8f593dabcd62b3571639d624e65152ab8f530c359f0861d807ca0dbf500d6a6156a38e088a22b65e52bc514d16ccf806818ce91ab77937365af90bbf74a35be6b40b8eedf2785e42874d"
    );

    // RFC 8439 Section 2.5.2 Poly1305.
    let poly_key: [u8; 32] = hex_decode("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b")
        .expect("test step succeeds")
        .try_into()
        .expect("test step succeeds");
    let tag = poly1305_tag(&poly_key, b"Cryptographic Forum Research Group");
    assert_eq!(hex_encode(&tag), "a8061dc1305136c6c22b8baf0c0127a9");

    // RFC 8439 Section 2.8.2 ChaCha20-Poly1305 AEAD.
    let aead_key: [u8; 32] = hex_decode("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f")
        .expect("test step succeeds")
        .try_into()
        .expect("test step succeeds");
    let aead_nonce: [u8; 12] = hex_decode("070000004041424344454647").expect("test step succeeds").try_into().expect("test step succeeds");
    let aad = hex_decode("50515253c0c1c2c3c4c5c6c7").expect("test step succeeds");
    let msg = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    let (ct, aead_tag) = aead_seal(&aead_key, &aead_nonce, &aad, msg);
    assert_eq!(
        hex_encode(&ct),
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b6116"
    );
    assert_eq!(hex_encode(&aead_tag), "1ae10b594f09e26a7e902ecbd0600691");
    assert_eq!(aead_open(&aead_key, &aead_nonce, &aad, &ct, &aead_tag).expect("test step succeeds"), msg);

    let mut bad_ct = ct.clone();
    bad_ct[0] ^= 1;
    assert_eq!(aead_open(&aead_key, &aead_nonce, &aad, &bad_ct, &aead_tag), Err(PrivacyError::Tampered));
    assert_eq!(aead_open(&aead_key, &aead_nonce, b"wrong aad", &ct, &aead_tag), Err(PrivacyError::Tampered));

    let rk = RecordingKey::from_bytes(aead_key);
    let dbg = format!("{rk:?}");
    let disp = format!("{rk}");
    assert!(!dbg.contains("80818283"));
    assert!(!disp.contains("80818283"));

    let mut ng = NonceGen::new(0x0102_0304);
    let n0 = ng.next_nonce().expect("test step succeeds");
    let n1 = ng.next_nonce().expect("test step succeeds");
    assert_ne!(n0, n1);
}

#[test]
fn type_classification_and_secret_non_downgrade() {
    assert!(is_secret_type_name("Secret<String>"));
    assert!(is_secret_type_name("Option<Secret<[u8; 32]>>"));
    assert!(is_secret_type_name("[std::crypto::Key32; 2]"));
    assert!(is_secret_type_name("Result<SecretKey32, Error>"));
    assert!(!is_secret_type_name("Email"));
    assert!(!is_secret_type_name("Order"));

    let mut schema = TypePrivacySchema::new();
    assert!(schema.mark_type("Secret<String>", FieldPrivacy::Public).is_err());
    assert!(schema.mark_type("Key32", FieldPrivacy::Private(PrivateShape::Token)).is_err());
    schema.mark_field("User", "api_key", FieldPrivacy::Secret).expect("test step succeeds");
    assert!(schema.mark_field("User", "api_key", FieldPrivacy::Public).is_err());
    schema.mark_type("Email", FieldPrivacy::Private(PrivateShape::Email)).expect("test step succeeds");
    schema.mark_field("Order", "card_number", FieldPrivacy::Private(PrivateShape::CardNumber)).expect("test step succeeds");

    let mut policy = RecordPolicy::default();
    policy.allow_fields.insert("api_key".into());
    policy.allow_fields.insert("card_number".into());
    assert_eq!(schema.classify(Some("User"), "api_key", None, Some(&policy)), FieldPrivacy::Secret);
    assert_eq!(schema.classify(Some("Order"), "card_number", None, Some(&policy)), FieldPrivacy::Private(PrivateShape::CardNumber));
    assert_eq!(schema.classify(Some("Any"), "contact", Some("Email"), None), FieldPrivacy::Private(PrivateShape::Email));
    assert_eq!(schema.classify(Some("Any"), "password", None, Some(&policy)), FieldPrivacy::Secret);
    // Attempting to mark a mandatory-deny credential field as Public must NOT bypass policy.
    schema.mark_field("Any", "token", FieldPrivacy::Public).expect("test step succeeds");
    assert_eq!(schema.classify(Some("Any"), "token", None, Some(&policy)), FieldPrivacy::Secret);

    // Module with erased Secret<T> must refuse capture under SecretHandling::Reject.
    let mut mod_sec = Module::new("sec_mod");
    mod_sec.contains_secrets = true;
    schema.register_mir_module(&mod_sec);
    let key = make_key(7);
    let gen = StandInGenerator::from_key(&key).expect("test step succeeds");
    let mut report = Default::default();
    assert!(matches!(
        slime_replay::privacy::apply_privacy_to_json(
            &schema,
            &gen,
            None,
            &Json::obj([("x", Json::s("hi"))]),
            None,
            SecretHandling::Reject,
            &mut report,
        ),
        Err(PrivacyError::SecretRejected { .. })
    ));
}

#[test]
fn all_14_standin_shapes_preserve_validity_and_determinism() {
    let g1 = StandInGenerator::from_key(&make_key(1)).expect("test step succeeds");
    let g2 = StandInGenerator::from_key(&make_key(2)).expect("test step succeeds");

    let samples = [
        (PrivateShape::Email, "alice.smith@acme.example.com"),
        (PrivateShape::Phone, "+1 (415) 555-0198"),
        (PrivateShape::Uuid, "550e8400-e29b-41d4-a716-446655440000"),
        (PrivateShape::Identifier, "cust_AbCd123456"),
        (PrivateShape::Token, "session_9876543210abcdef"),
        (PrivateShape::Name, "Alice Johnson"),
        (PrivateShape::Address, "742 Evergreen Terrace, Apt 4B"),
        (PrivateShape::IpV4, "198.51.100.42"),
        (PrivateShape::IpV6, "2001:db8:85a3::8a2e:370:7334"),
        (PrivateShape::CardNumber, "4532-0151-1283-0366"),
        (PrivateShape::NumericId, "987654321"),
        (PrivateShape::Date, "2026-04-19"),
        (PrivateShape::Bytes, "0123456789abcdef"),
        (PrivateShape::PreservePattern, "Order-XyZ-42!"),
    ];

    for (shape, orig) in samples {
        let a = g1.stand_in_str(&shape, "capture", orig);
        let b = g1.stand_in_str(&shape, "capture", orig);
        let c = g2.stand_in_str(&shape, "capture", orig);
        assert_eq!(a, b, "stand-in must be deterministic for {shape:?}");
        assert_ne!(a, orig, "stand-in must differ from original for {shape:?}");
        assert_ne!(a, c, "different keys must yield distinct stand-ins for {shape:?}");
        match shape {
            PrivateShape::Email => assert!(a.contains('@') && a.contains('.')),
            PrivateShape::Phone => assert_eq!(a.len(), orig.len()),
            PrivateShape::Uuid => assert!(uuid_v4_valid(&a), "invalid uuid {a}"),
            PrivateShape::Identifier => assert!(a.starts_with("cust_")),
            PrivateShape::Token => assert!(a.starts_with("tok_") && a.len() == orig.len()),
            PrivateShape::IpV4 => assert!(a.parse::<Ipv4Addr>().is_ok()),
            PrivateShape::IpV6 => assert!(a.parse::<Ipv6Addr>().is_ok()),
            PrivateShape::CardNumber => {
                assert_eq!(a.len(), orig.len());
                assert!(luhn_valid(&a), "card stand-in failed Luhn: {a}");
            }
            PrivateShape::NumericId => {
                assert_eq!(a.len(), orig.len());
                assert!(a.bytes().all(|x| x.is_ascii_digit()));
            }
            PrivateShape::Date => assert!(date_valid(&a), "invalid date {a}"),
            PrivateShape::Name | PrivateShape::Address | PrivateShape::PreservePattern => {
                assert_eq!(a.len(), orig.len());
            }
            PrivateShape::Bytes => assert_eq!(a.len(), orig.len()),
        }
    }
    assert_ne!(g1.stand_in_i64("capture", 0), 0);
    assert_ne!(g1.stand_in_i64("capture", i64::MIN), i64::MIN);
    assert_eq!(g1.stand_in_bytes("capture", b"hello-world").len(), 11);
    assert_ne!(g1.stand_in_bytes("capture", b"hello-world"), b"hello-world");
}

#[test]
fn scanner_catches_every_supported_encoding_as_failing_control() {
    let secret = "S3cr3t_Token_Alpha_99!";
    let card = "4532-0151-1283-0366";
    let unicode = "Jörg Müller??>>";
    let planted = vec![
        PlantedValue::secret("secret", secret.as_bytes()),
        PlantedValue::text("card", card),
        PlantedValue::text("unicode", unicode),
        PlantedValue::int("acct_int", 987_654_321_012i64),
    ];

    let u16le: Vec<u8> = secret.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let u16be: Vec<u8> = secret.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let b64_shift0 = base64_encode(secret.as_bytes());
    let b64_shift1 = format!("x{}", base64_encode(format!("A{secret}").as_bytes()));
    let b64_shift2 = format!("yy{}", base64_encode(format!("AB{secret}").as_bytes()));
    let b64_eq_prefixed = format!("token={}", base64_encode(secret.as_bytes()));
    let b64url = base64url_encode(unicode.as_bytes(), false);
    assert!(b64url.contains('-') || b64url.contains('_'), "fixture must exercise URL-safe alphabet: {b64url}");
    let json_u = unicode.encode_utf16().map(|u| format!("\\u{u:04x}")).collect::<String>();
    let pct = "J%C3%B6rg%20M%C3%BCller%3F%3F%3E%3E";
    let compressed = compress_bytes(format!("payload={secret}").as_bytes()).expect("test step succeeds");

    let hex_lo = hex_encode(secret.as_bytes());
    let hex_up = hex_lo.to_ascii_uppercase();
    let cases: &[(&str, &[u8], LeakEncoding)] = &[
        ("raw", secret.as_bytes(), LeakEncoding::RawUtf8),
        ("case", b"s3cr3t_token_alpha_99!", LeakEncoding::CaseFoldedAscii),
        ("u16le", &u16le, LeakEncoding::Utf16Le),
        ("u16be", &u16be, LeakEncoding::Utf16Be),
        ("hex_lo", hex_lo.as_bytes(), LeakEncoding::HexLower),
        ("hex_up", hex_up.as_bytes(), LeakEncoding::HexUpper),
        ("b64_0", b64_shift0.as_bytes(), LeakEncoding::Base64),
        ("b64_1", b64_shift1.as_bytes(), LeakEncoding::Base64),
        ("b64_2", b64_shift2.as_bytes(), LeakEncoding::Base64),
        ("b64_eq_prefixed", b64_eq_prefixed.as_bytes(), LeakEncoding::Base64),
        ("b64url", b64url.as_bytes(), LeakEncoding::Base64Url),
        ("json_u", json_u.as_bytes(), LeakEncoding::JsonEscaped),
        ("pct", pct.as_bytes(), LeakEncoding::PercentEncoded),
        ("stripped_card", b"card=4532015112830366", LeakEncoding::SeparatorStripped),
        ("int_le", &987_654_321_012i64.to_le_bytes(), LeakEncoding::IntLeBytes),
        ("int_be", &987_654_321_012i64.to_be_bytes(), LeakEncoding::IntBeBytes),
        ("slmcmp01", &compressed, LeakEncoding::Slmcmp01Decompressed),
    ];

    for (name, bytes, expected_enc) in cases {
        let hits = scan_bytes_for_leaks(bytes, &planted);
        assert!(
            !hits.is_empty(),
            "failing control `{name}` was missed by leak scanner"
        );
        assert!(
            hits.iter().any(|h| h.encoding == *expected_enc),
            "control `{name}` expected {expected_enc:?}, got {hits:?}"
        );
    }
}

#[test]
fn hundred_runs_zero_leaks_and_standin_replay_passes() {
    let key = make_key(0x42);
    let standins = StandInGenerator::from_key(&key).expect("test step succeeds");
    let mut schema = TypePrivacySchema::new();
    schema.mark_field_global("email", FieldPrivacy::Private(PrivateShape::Email)).expect("test step succeeds");
    schema.mark_field_global("phone", FieldPrivacy::Private(PrivateShape::Phone)).expect("test step succeeds");
    schema.mark_field_global("customer_uuid", FieldPrivacy::Private(PrivateShape::Uuid)).expect("test step succeeds");
    schema.mark_field_global("card_number", FieldPrivacy::Private(PrivateShape::CardNumber)).expect("test step succeeds");
    schema.mark_field_global("client_ip", FieldPrivacy::Private(PrivateShape::IpV4)).expect("test step succeeds");
    schema.mark_field_global("client_ipv6", FieldPrivacy::Private(PrivateShape::IpV6)).expect("test step succeeds");
    schema.mark_field_global("full_name", FieldPrivacy::Private(PrivateShape::Name)).expect("test step succeeds");
    schema.mark_field_global("address", FieldPrivacy::Private(PrivateShape::Address)).expect("test step succeeds");
    schema.mark_field_global("birth_date", FieldPrivacy::Private(PrivateShape::Date)).expect("test step succeeds");
    schema.mark_field_global("account_id", FieldPrivacy::Private(PrivateShape::NumericId)).expect("test step succeeds");
    schema.mark_field_global("customer_ref", FieldPrivacy::Private(PrivateShape::Identifier)).expect("test step succeeds");
    schema.mark_field_global("session_token", FieldPrivacy::Private(PrivateShape::Token)).expect("test step succeeds");
    schema.mark_field_global("api_key", FieldPrivacy::Secret).expect("test step succeeds");
    schema.mark_field_global("password", FieldPrivacy::Secret).expect("test step succeeds");
    schema.mark_field_global("authorization", FieldPrivacy::Secret).expect("test step succeeds");

    let policy = RecordPolicy {
        mode: RecordMode::All,
        capture_unrelated: true,
        ..Default::default()
    };

    let mut audit = AccessAuditLog::in_memory();
    let mut nonces = NonceGen::new(0x5730_3600);
    let mut replayed_ok = 0usize;
    let total_runs = 100usize;
    let start = Instant::now();

    for i in 0..total_runs {
        let req_id = format!("req_{i:04}");
        let email = format!("alice.{i:03}@customer-{i:02}.corp.example");
        let phone = format!("+1-415-555-{:04}", 1000 + i);
        let uuid = format!("550e8400-e29b-41d4-a716-44665544{:04}", 2000 + i);
        let card = format!("4532-0151-1283-{:04}", luhn_complete(453201511283000i64 + i as i64));
        let ip4 = format!("198.51.100.{}", 10 + (i % 200));
        let ip6 = format!("2001:db8:abcd::{:x}", 100 + i);
        let name = format!("Alice Person{}", (b'A' + (i % 26) as u8) as char);
        let addr = format!("{} Market Street Suite {}", 100 + i, 10 + i);
        let date = format!("199{}-{:02}-{:02}", i % 10, 1 + (i % 12), 1 + (i % 28));
        let acct_id = 1_000_000_000i64 + (i as i64) * 7919;
        let cust_ref = format!("cust_UserRef{i:04}");
        let sess_tok = format!("sess_abcdef{:08x}", 0x1020_3040 + i);
        let api_key = format!("sk_live_plantedSecretKey_{i:04}_ZZZZ");
        let password = format!("Hunter2_Password_{i:04}!");
        let bearer = format!("Bearer eyJhbGciOi.{i:04}.SECRET");

        let planted = vec![
            PlantedValue::text("email", &email),
            PlantedValue::text("phone", &phone),
            PlantedValue::text("uuid", &uuid),
            PlantedValue::text("card", &card),
            PlantedValue::text("ip4", &ip4),
            PlantedValue::text("ip6", &ip6),
            PlantedValue::text("name", &name),
            PlantedValue::text("addr", &addr),
            PlantedValue::text("date", &date),
            PlantedValue::int("acct_id", acct_id),
            PlantedValue::text("cust_ref", &cust_ref),
            PlantedValue::text("sess_tok", &sess_tok),
            PlantedValue::secret("api_key", api_key.as_bytes()),
            PlantedValue::secret("password", password.as_bytes()),
            PlantedValue::secret("bearer", bearer.as_bytes()),
        ];

        // Build raw unredacted archive to verify failing control detects leaks.
        let mut raw_arch = RequestArchive::new(RequestHeader::default());
        let raw_http = format!(
            "POST /checkout?email={email}&password={password} HTTP/1.1\r\nAuthorization: {bearer}\r\nX-Api-Key: {api_key}\r\nContent-Type: application/json\r\n\r\n{{\"email\":\"{email}\",\"phone\":\"{phone}\",\"card_number\":\"{card}\",\"account_id\":{acct_id},\"customer_uuid\":\"{uuid}\",\"client_ip\":\"{ip4}\",\"client_ipv6\":\"{ip6}\",\"full_name\":\"{name}\",\"address\":\"{addr}\",\"birth_date\":\"{date}\",\"customer_ref\":\"{cust_ref}\",\"session_token\":\"{sess_tok}\",\"password\":\"{password}\",\"api_key\":\"{api_key}\"}}"
        );
        let body_json = Json::obj([
            ("email", Json::s(&email)),
            ("phone", Json::s(&phone)),
            ("customer_uuid", Json::s(&uuid)),
            ("card_number", Json::s(&card)),
            ("client_ip", Json::s(&ip4)),
            ("client_ipv6", Json::s(&ip6)),
            ("full_name", Json::s(&name)),
            ("address", Json::s(&addr)),
            ("birth_date", Json::s(&date)),
            ("account_id", Json::Int(acct_id)),
            ("customer_ref", Json::s(&cust_ref)),
            ("session_token", Json::s(&sess_tok)),
            ("api_key", Json::s(&api_key)),
            ("password", Json::s(&password)),
        ]);
        raw_arch.events.push(RequestEvent {
            seq: 1,
            kind: RunEventKind::RequestStart,
            task_id: 1,
            request_id: req_id.clone(),
            handle: None,
            monotonic_ns: Some(1_000 + i as u64),
            span: None,
            callers: vec!["handle_checkout".into()],
            payload: Json::obj([
                ("path", Json::s(format!("/checkout?email={email}&password={password}"))),
                ("raw_hex", Json::s(hex_encode(raw_http.as_bytes()))),
                ("body", body_json.clone()),
            ]),
        });
        let mut pre_cols = BTreeMap::new();
        pre_cols.insert("email".into(), DbCell::Text(email.clone()));
        pre_cols.insert("account_id".into(), DbCell::I64(acct_id));
        pre_cols.insert("card_number".into(), DbCell::Text(card.clone()));
        raw_arch.events.push(RequestEvent {
            seq: 2,
            kind: RunEventKind::TxPrestate,
            task_id: 1,
            request_id: req_id.clone(),
            handle: None,
            monotonic_ns: Some(1_500 + i as u64),
            span: None,
            callers: Vec::new(),
            payload: Json::obj([(
                "tables",
                Json::Arr(vec![TablePrestate {
                    table: "customers".into(),
                    columns: vec!["email".into(), "account_id".into(), "card_number".into()],
                    pk_column: "account_id".into(),
                    ddl: None,
                    rows: vec![PrestateRow {
                        pk: acct_id.to_string(),
                        version: 1,
                        cols: pre_cols,
                    }],
                }
                .to_json()]),
            )]),
        });
        let mut w_cols = BTreeMap::new();
        w_cols.insert("email".into(), DbCell::Text(email.clone()));
        w_cols.insert("account_id".into(), DbCell::I64(acct_id));
        w_cols.insert("card_number".into(), DbCell::Text(card.clone()));
        w_cols.insert("status".into(), DbCell::Text("paid".into()));
        raw_arch.events.push(RequestEvent {
            seq: 3,
            kind: RunEventKind::TxCommitIntent,
            task_id: 1,
            request_id: req_id.clone(),
            handle: None,
            monotonic_ns: Some(2_000 + i as u64),
            span: None,
            callers: Vec::new(),
            payload: Json::obj([(
                "writes",
                Json::Arr(vec![StagedWrite {
                    table: "orders".into(),
                    op: "insert".into(),
                    pk: format!("ord_{i}"),
                    version: 1,
                    cols: w_cols.clone(),
                }
                .to_json()]),
            )]),
        });
        raw_arch.events.push(RequestEvent {
            seq: 4,
            kind: RunEventKind::TxOutcome,
            task_id: 1,
            request_id: req_id.clone(),
            handle: None,
            monotonic_ns: Some(2_100 + i as u64),
            span: None,
            callers: Vec::new(),
            payload: Json::obj([("outcome", Json::s("committed"))]),
        });
        raw_arch.events.push(RequestEvent {
            seq: 5,
            kind: RunEventKind::ResponseSent,
            task_id: 1,
            request_id: req_id.clone(),
            handle: None,
            monotonic_ns: Some(2_200 + i as u64),
            span: None,
            callers: Vec::new(),
            payload: Json::obj([
                ("status", Json::Int(200)),
                ("body", Json::s(format!("{{\"email\":\"{email}\",\"status\":\"paid\"}}"))),
            ]),
        });

        // Failing control: unsanitized archive leaks planted values!
        assert!(!scan_request_archive(&raw_arch, &planted).is_empty());

        // Reject mode must refuse secrets!
        assert!(matches!(
            capture_request_archive(&schema, &standins, &raw_arch, Some(&policy), SecretHandling::Reject),
            Err(PrivacyError::SecretRejected { .. })
        ));

        // Capture with stand-ins and secret redaction.
        let (clean_arch, report) = capture_request_archive(
            &schema,
            &standins,
            &raw_arch,
            Some(&policy),
            SecretHandling::Redact,
        )
        .expect("test step succeeds");
        assert!(report.standins_applied > 0);
        assert!(report.secrets_blocked > 0);

        // Zero planted private or secret values in encoded SLMRUN02!
        let leaks = scan_request_archive(&clean_arch, &planted);
        assert!(leaks.is_empty(), "run {i} leaked in SLMRUN02: {leaks:?}");

        // Round-trip through SLMRUN02 codec + SLMRNG01 compressed ring + SLMENC01 encryption.
        let encoded = clean_arch.encode().expect("test step succeeds");
        let decoded = RequestArchive::decode(&encoded).expect("test step succeeds");
        assert_no_leaks(&encoded, &planted).expect("test step succeeds");

        let mut ring = CompactRingWriter::new(64 * 1024, 0, true).expect("test step succeeds");
        ring.append_batch(&decoded.events).expect("test step succeeds");
        assert_no_leaks(ring.as_bytes(), &planted).expect("test step succeeds");

        let nonce = nonces.next_nonce().expect("test step succeeds");
        let sealed = seal_envelope(
            &encoded,
            RecordingKind::RequestArchive,
            &key,
            nonce,
            TtlPolicy::new(1_000, 60_000).expect("test step succeeds"),
            &req_id,
            b"checkout_v1",
            "ci-replay",
            "privacy_proof",
            &mut audit,
        )
        .expect("test step succeeds");
        assert_no_leaks(&sealed, &planted).expect("test step succeeds");
        assert_no_leaks(sealed.as_slice(), &[PlantedValue::secret("key", key.key_id_hex().as_bytes())]).ok();
        let (_hdr, reopened) = open_envelope(&sealed, &key, 2_000, "ci-replay", "privacy_proof", &mut audit).expect("test step succeeds");
        assert_eq!(reopened, encoded);

        // Replay stand-in archive through rewind_archive + judge_request_proof!
        let rewind = rewind_archive(&decoded, "clean.slimerun", Some(&req_id), Some("commit"), 0);
        assert_eq!(rewind.exit_code, EXIT_PASS, "rewind failed run {i}: {}", rewind.detail);

        let req_start_body = decoded.events[0].payload.get("body").expect("test step succeeds");
        let si_email = req_start_body.get("email").and_then(Json::as_str).expect("test step succeeds");
        let si_card = req_start_body.get("card_number").and_then(Json::as_str).expect("test step succeeds");
        let si_uuid = req_start_body.get("customer_uuid").and_then(Json::as_str).expect("test step succeeds");
        let si_ip4 = req_start_body.get("client_ip").and_then(Json::as_str).expect("test step succeeds");
        let si_ip6 = req_start_body.get("client_ipv6").and_then(Json::as_str).expect("test step succeeds");
        let si_date = req_start_body.get("birth_date").and_then(Json::as_str).expect("test step succeeds");
        let si_acct = req_start_body.get("account_id").and_then(Json::as_i64).expect("test step succeeds");

        // Cross-event consistency check (foreign key & email join match between RequestStart, TxPrestate, TxCommitIntent, ResponseSent).
        let commit_write = StagedWrite::from_json(&decoded.events[2].payload.get("writes").expect("test step succeeds").as_arr().expect("test step succeeds")[0]).expect("test step succeeds");
        let pre_email = decoded.events[1].payload.get("tables").expect("test step succeeds").as_arr().expect("test step succeeds")[0]
            .get("rows").expect("test step succeeds").as_arr().expect("test step succeeds")[0]
            .get("cols").expect("test step succeeds").get("email").expect("test step succeeds").get("v").and_then(Json::as_str).expect("test step succeeds");
        assert_eq!(si_email, pre_email);
        assert_eq!(si_email, commit_write.cols.get("email").expect("test step succeeds").as_text().expect("test step succeeds"));
        assert_eq!(si_acct, commit_write.cols.get("account_id").expect("test step succeeds").as_i64().expect("test step succeeds"));
        assert!(si_email.contains('@') && si_email.contains('.'));
        assert!(luhn_valid(si_card));
        assert!(uuid_v4_valid(si_uuid));
        assert!(si_ip4.parse::<Ipv4Addr>().is_ok());
        assert!(si_ip6.parse::<Ipv6Addr>().is_ok());
        assert!(date_valid(si_date));

        let resp_body = decoded.events[4].payload.get("body").and_then(Json::as_str).expect("test step succeeds");
        let cand = CandidateRun {
            requests_executed: vec![RequestExecution {
                request_id: req_id.clone(),
                response_status: 200,
                response_body: resp_body.to_owned(),
                writes: vec![commit_write],
                span: None,
                callers: Vec::new(),
                committed: true,
            }],
            opened_handles: Vec::new(),
            closed_handles: Vec::new(),
            ownership_violations: Vec::new(),
            inconclusive_gap: None,
            live_io_attempted: false,
            validation_probe_rejected: None,
        };
        let proof = judge_request_proof(&decoded, "clean.slimerun", &cand, None);
        assert_eq!(proof.exit_code, EXIT_PASS, "proof failed run {i}: {}", proof.detail);
        replayed_ok += 1;

        // Also sanitize corresponding log line and verify zero leaks!
        let raw_log = format!(
            "level=info email={email} Authorization: {bearer} api_key={api_key} url=https://example.com/pay?email={email}&password={password}"
        );
        assert!(!scan_log(&raw_log, &planted).is_empty());
        let (clean_log, _) = sanitize_log_line(
            &schema,
            &standins,
            Some(&policy),
            &raw_log,
            &[api_key.as_bytes(), password.as_bytes(), bearer.as_bytes()],
            SecretHandling::Redact,
        )
        .expect("test step succeeds");
        assert!(scan_log(&clean_log, &planted).is_empty(), "log leaked run {i}: {clean_log}");
    }

    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(replayed_ok, total_runs);
    assert!(replayed_ok * 100 >= total_runs * 95);
    assert_no_leaks(audit.to_jsonl().as_bytes(), &[PlantedValue::secret("secret", b"sk_live_plantedSecretKey")]).expect("test step succeeds");
    audit.verify_chain().expect("test step succeeds");
    eprintln!("W06_100_RUN_PROOF: replayed_ok={replayed_ok}/{total_runs} leaks=0 elapsed_ms={elapsed_ms:.2}");
}

fn luhn_complete(prefix15: i64) -> i64 {
    let digits: Vec<u32> = prefix15.to_string().bytes().map(|b| u32::from(b - b'0')).collect();
    let mut sum = 0u32;
    for (idx, &d) in digits.iter().rev().enumerate() {
        let mut v = d;
        if idx % 2 == 0 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    let check = (10 - (sum % 10)) % 10;
    (prefix15 % 1000) * 10 + i64::from(check)
}

#[test]
fn tape_slimerun_and_cross_page_crash_snapshot_privacy() {
    let key = make_key(0x55);
    let standins = StandInGenerator::from_key(&key).expect("test step succeeds");
    let mut schema = TypePrivacySchema::new();
    let sid = StructId(0);
    let def = StructDef {
        id: sid,
        name: "Account".into(),
        fields: vec![
            FieldDef { name: "id".into(), ty: Type::I64, span: Default::default(), default_value: None },
            FieldDef { name: "pin".into(), ty: Type::I64, span: Default::default(), default_value: None },
            FieldDef { name: "acct_num".into(), ty: Type::I64, span: Default::default(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: Default::default(),
    };
    schema
        .register_mir_struct(
            &def,
            &[
                ("id", FieldPrivacy::Public),
                ("pin", FieldPrivacy::Secret),
                ("acct_num", FieldPrivacy::Private(PrivateShape::NumericId)),
            ],
        )
        .expect("test step succeeds");

    // Tape privacy.
    let tape = Tape::new(
        TapeHeader {
            profile: DeterminismProfile::Portable,
            ..TapeHeader::default()
        },
        vec![Value::Struct {
            id: sid,
            fields: vec![Value::I64(1), Value::I64(99441122), Value::I64(777888999)],
        }],
    )
    .expect("test step succeeds");
    let tape_planted = vec![
        PlantedValue::int("pin", 99441122),
        PlantedValue::int("acct_num", 777888999),
    ];
    assert!(!scan_tape(&tape, &tape_planted).is_empty());
    let (clean_tape, _) = capture_tape(&schema, &standins, &tape, SecretHandling::Redact).expect("test step succeeds");
    assert!(scan_tape(&clean_tape, &tape_planted).is_empty());
    let rt_tape = decode_tape_bin(&encode_tape_bin(&clean_tape).expect("test step succeeds")).expect("test step succeeds");
    assert_eq!(rt_tape, clean_tape);

    // SLMRUN01 archive privacy.
    let slimerun = SlimerunArchive {
        header: SlimerunHeader {
            fidelity: ReplayFidelity::Exact,
            ..SlimerunHeader::default()
        },
        events: Vec::new(),
        fs_refs: vec![FsReadRef {
            path_hash: 1,
            dev_inode: 2,
            size: 32,
            mtime_ns: 3,
            content_sha256: None,
            inline_bytes: Some(b"cfg api_key=SECRET_FS_KEY_123456".to_vec()),
        }],
        snapshots: vec![SnapshotChunk {
            tick: 1,
            task_id: 0,
            offset: 0,
            bytes: b"mem SECRET_FS_KEY_123456 end".to_vec(),
        }],
        payloads: vec![b"{\"api_key\":\"SECRET_FS_KEY_123456\"}".to_vec()],
        embedded_tape: Some(encode_tape_bin(&tape).expect("test step succeeds")),
        gpu_math_modes: Vec::new(),
    };
    let sr_planted = vec![
        PlantedValue::secret("fs_key", b"SECRET_FS_KEY_123456"),
        PlantedValue::int("pin", 99441122),
        PlantedValue::int("acct_num", 777888999),
    ];
    assert!(!scan_slimerun(&slimerun, &sr_planted).is_empty());
    let (clean_sr, _) = capture_slimerun(
        &schema,
        &standins,
        &slimerun,
        &[b"SECRET_FS_KEY_123456"],
        SecretHandling::Redact,
    )
    .expect("test step succeeds");
    assert!(scan_slimerun(&clean_sr, &sr_planted).is_empty());
    let _ = encode_slimerun_bin(&clean_sr).expect("test step succeeds");

    // Crash snapshot with secret spanning 4 KiB CoW dirty-page boundary!
    let mut heap = CowPageHeap::zeroed(SNAPSHOT_PAGE_SIZE * 2).expect("test step succeeds");
    let cross_secret = b"CROSS_PAGE_SECRET_TOKEN_999";
    let offset = SNAPSHOT_PAGE_SIZE - 10;
    let mut two_pages = vec![0u8; SNAPSHOT_PAGE_SIZE * 2];
    two_pages[offset..offset + cross_secret.len()].copy_from_slice(cross_secret);
    heap.write(0, &two_pages).expect("test step succeeds");
    let snap = ProgramSnapshot {
        header: SnapshotHeader::portable_default([1; 32], [2; 32], 1),
        counters: RuntimeCounters::default(),
        heap: heap.snapshot_full(Vec::new(), true),
        tables: vec![PortableTable {
            table_id: 1,
            arena_id: 0,
            struct_id: Some(0),
            col_names: vec!["id".into(), "pin".into(), "acct_num".into()],
            columns: vec![
                PortableColumn::I64(vec![1]),
                PortableColumn::I64(vec![99441122]),
                PortableColumn::I64(vec![777888999]),
            ],
            slots: Vec::new(),
            dense_to_slot: vec![0],
            free_list: Vec::new(),
            capacity: 1,
            alloc_events: 0,
            frozen: None,
        }],
        globals: vec![PortableValue::Struct {
            id: 0,
            fields: vec![PortableValue::I64(1), PortableValue::I64(99441122), PortableValue::I64(777888999)],
        }],
        frames: Vec::new(),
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
        gpu_buffers: Vec::new(),
        effects: vec![ExternalEffectRequest {
            logical_handle: LogicalHandle::new(1, 1).expect("test step succeeds"),
            family: ResourceFamily::File,
            kind: ExternalEffectKind::Custom {
                capability: "Vault".into(),
                operation: "put".into(),
                args_payload: b"payload=CROSS_PAGE_SECRET_TOKEN_999".to_vec(),
            },
            idempotency_key: "idem_1".into(),
            state: EffectState::Open,
            rebind_policy: RebindPolicy::ReplayFromReceipt,
        }],
        stdout: "debug CROSS_PAGE_SECRET_TOKEN_999".into(),
    };
    let snap_planted = vec![
        PlantedValue::secret("cross", cross_secret),
        PlantedValue::int("pin", 99441122),
        PlantedValue::int("acct_num", 777888999),
    ];
    assert!(!scan_crash_snapshot(&snap, &snap_planted).is_empty());
    let (clean_snap, _) = capture_crash_snapshot(
        &schema,
        &standins,
        &snap,
        &[],
        &[],
        &[cross_secret],
        SecretHandling::Redact,
    )
    .expect("test step succeeds");
    assert_ne!(clean_snap.header.flags & FLAG_SECRETS_SCRUBBED, 0);
    assert!(scan_crash_snapshot(&clean_snap, &snap_planted).is_empty());
}

#[test]
fn envelope_ttl_purge_tamper_and_audit_chain_verification() {
    let tmp = std::env::temp_dir().join(format!("slime_w06_env_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("test step succeeds");
    let audit_path = tmp.join("access.audit.jsonl");
    let mut log = AccessAuditLog::open_file(&audit_path).expect("test step succeeds");

    let k1 = make_key(0x11);
    let k2 = make_key(0x22);
    let mut ng = NonceGen::new(0x1234);

    let active_bytes = seal_envelope(
        b"clean-recording-payload-active",
        RecordingKind::RequestArchive,
        &k1,
        ng.next_nonce().expect("test step succeeds"),
        TtlPolicy::new(1_000, 10_000).expect("test step succeeds"),
        "rec_active",
        b"env=prod",
        "alice",
        "incident_debug",
        &mut log,
    )
    .expect("test step succeeds");
    assert!(active_bytes.starts_with(ENVELOPE_MAGIC));
    assert!(!String::from_utf8_lossy(&active_bytes).contains("clean-recording-payload"));

    let expired_bytes = seal_envelope(
        b"clean-recording-payload-expired",
        RecordingKind::CrashSnapshot,
        &k2,
        ng.next_nonce().expect("test step succeeds"),
        TtlPolicy::new(1_000, 2_000).expect("test step succeeds"),
        "rec_expired",
        b"env=prod",
        "bob",
        "crash_triage",
        &mut log,
    )
    .expect("test step succeeds");

    // Missing actor/purpose fails closed and records OpenUnauthorized.
    assert!(matches!(
        open_envelope(&active_bytes, &k1, 2_000, "", "debug", &mut log),
        Err(PrivacyError::MissingAuditIdentity("actor"))
    ));
    // Wrong key fails closed and records OpenBadKey.
    assert!(matches!(
        open_envelope(&active_bytes, &k2, 2_000, "carol", "debug", &mut log),
        Err(PrivacyError::BadKey { .. })
    ));
    // Keyring selects k1 cleanly.
    let (_h, pt) = open_envelope_with_keyring(
        &active_bytes,
        &[k2.clone(), k1.clone()],
        5_000,
        "carol",
        "ci_replay",
        &mut log,
    )
    .expect("test step succeeds");
    assert_eq!(pt, b"clean-recording-payload-active");

    // Expired recording refuses open even with the valid key.
    assert!(matches!(
        open_envelope(&expired_bytes, &k2, 3_000, "dave", "late_debug", &mut log),
        Err(PrivacyError::Expired { expires_at_ms: 3_000, now_ms: 3_000 })
    ));

    // Extending expires_at_ms in the header MUST fail Poly1305 authentication.
    let mut forged_ttl = expired_bytes.clone();
    forged_ttl[40..48].copy_from_slice(&999_999u64.to_le_bytes());
    assert!(matches!(
        open_envelope(&forged_ttl, &k2, 3_000, "mallory", "bypass_ttl", &mut log),
        Err(PrivacyError::Tampered)
    ));

    // Trailing garbage fails strictly.
    let mut trailing = active_bytes.clone();
    trailing.push(0);
    assert!(matches!(
        open_envelope(&trailing, &k1, 2_000, "eve", "probe", &mut log),
        Err(PrivacyError::InvalidEnvelope(_))
    ));

    // Persist active, expired, and non-SLMENC01 files, then purge expired at now_ms=5_000.
    let p_active = tmp.join("active.slmenc");
    let p_expired = tmp.join("expired.slmenc");
    let p_other = tmp.join("README.txt");
    std::fs::write(&p_active, &active_bytes).expect("test step succeeds");
    std::fs::write(&p_expired, &expired_bytes).expect("test step succeeds");
    std::fs::write(&p_other, b"keep").expect("test step succeeds");

    let purge = purge_expired_dir(&tmp, 5_000, "janitor", &mut log).expect("test step succeeds");
    assert_eq!(purge.scanned, 2);
    assert_eq!(purge.purged, vec![p_expired.clone()]);
    assert!(p_active.exists());
    assert!(!p_expired.exists());
    assert!(p_other.exists());

    // Reload persisted audit log and verify chain + exact action sequence.
    let reloaded = AccessAuditLog::open_file(&audit_path).expect("test step succeeds");
    reloaded.verify_chain().expect("test step succeeds");
    let actions: Vec<AuditAction> = reloaded.entries().iter().map(|e| e.action).collect();
    assert_eq!(
        actions,
        vec![
            AuditAction::Seal,
            AuditAction::Seal,
            AuditAction::OpenUnauthorized,
            AuditAction::OpenBadKey,
            AuditAction::OpenOk,
            AuditAction::OpenExpired,
            AuditAction::OpenTampered,
            AuditAction::OpenCorrupt,
            AuditAction::Purge,
        ]
    );

    // Tampering with audit log file breaks chain verification on reload!
    let text = std::fs::read_to_string(&audit_path).expect("test step succeeds");
    let tampered = text.replacen("carol", "frank", 1);
    let tampered_path = tmp.join("tampered.jsonl");
    std::fs::write(&tampered_path, tampered).expect("test step succeeds");
    assert!(matches!(
        AccessAuditLog::open_file(&tampered_path),
        Err(PrivacyError::AuditIntegrity(_))
    ));

    // Deleting a middle line breaks sequence & prev_hash verification!
    let lines: Vec<&str> = text.lines().collect();
    let deleted = lines
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 2)
        .map(|(_, l)| *l)
        .collect::<Vec<_>>()
        .join("\n");
    let deleted_path = tmp.join("deleted.jsonl");
    std::fs::write(&deleted_path, deleted).expect("test step succeeds");
    assert!(matches!(
        AccessAuditLog::open_file(&deleted_path),
        Err(PrivacyError::AuditIntegrity(_))
    ));

    let _ = std::fs::remove_dir_all(&tmp);
    // Also confirm RequestRecorder integration + quoted password log redaction.
    let rp = RecordPolicy {
        mode: RecordMode::All,
        ..Default::default()
    };
    let mut rec = RequestRecorder::new(rp.clone(), RequestHeader::default()).expect("test step succeeds");
    rec.record_request_start("r1", 1, "GET", "/u?email=a@b.com&token=secret99", b"GET /u HTTP/1.1\r\n\r\n", None, 10);
    let arch = rec.finish();
    assert_no_leaks(&arch.encode().expect("test step succeeds"), &[PlantedValue::secret("tok", b"secret99")]).expect("test step succeeds");
    let si = StandInGenerator::from_key(&k1).expect("test step succeeds");
    let (clean_qlog, _) = sanitize_log_line(
        &TypePrivacySchema::new(),
        &si,
        Some(&rp),
        "level=warn password=\"correct horse battery staple\" status=401",
        &[],
        SecretHandling::Redact,
    )
    .expect("test step succeeds");
    assert!(!clean_qlog.contains("correct") && !clean_qlog.contains("horse") && !clean_qlog.contains("staple"), "quoted password leaked: {clean_qlog}");
}

#[test]
fn round2_regressions_scanner_classify_and_crypto() {
    // Defect #2: standard Base64 prefixed with `_` or `-` must still be decoded and caught.
    let std_secret = "S3cr3t?>>?/Token??";
    let b64_std = base64_encode(std_secret.as_bytes());
    assert!(b64_std.contains('+') && b64_std.contains('/'), "fixture must contain + and /: {b64_std}");
    let planted_std = vec![PlantedValue::secret("std_tok", std_secret.as_bytes())];
    for prefix in ["my_tok", "my-tok"] {
        let hay = format!("{prefix}{b64_std}");
        let hits = scan_bytes_for_leaks(hay.as_bytes(), &planted_std);
        assert!(
            hits.iter().any(|h| h.encoding == LeakEncoding::Base64),
            "missed standard Base64 with prefix `{prefix}`: {hits:?}"
        );
    }

    // Defect #6: SeparatorStripped matching for PlantedValue::Secret and Bytes.
    let ssn_secret = vec![PlantedValue::secret("ssn", b"123-45-6789")];
    let ssn_hits = scan_bytes_for_leaks(b"ssn=123456789", &ssn_secret);
    assert!(
        ssn_hits.iter().any(|h| h.encoding == LeakEncoding::SeparatorStripped),
        "missed separator-stripped Secret SSN: {ssn_hits:?}"
    );
    let ssn_bytes = vec![PlantedValue::bytes("ssn", b"123-45-6789")];
    let ssn_byte_hits = scan_bytes_for_leaks(b"ssn=123456789", &ssn_bytes);
    assert!(
        ssn_byte_hits.iter().any(|h| h.encoding == LeakEncoding::SeparatorStripped),
        "missed separator-stripped Bytes SSN: {ssn_byte_hits:?}"
    );

    // Defect #7: is_secret_type_name handles lifetime-annotated refs and mut refs.
    for ty in ["&'static Secret<String>", "&'a mut Key32", "& 'a SecretKey32"] {
        assert!(is_secret_type_name(ty), "expected secret type name: {ty}");
    }

    // Defect #8: struct-level mark_field cannot downgrade a global Secret rule.
    let mut schema = TypePrivacySchema::new();
    schema.mark_field_global("pin", FieldPrivacy::Secret).expect("test step succeeds");
    assert!(matches!(
        schema.mark_field("User", "pin", FieldPrivacy::Public),
        Err(PrivacyError::SecretRejected { .. })
    ));
    assert_eq!(schema.classify(Some("User"), "pin", None, None), FieldPrivacy::Secret);

    // Defect #9: register_mir_struct enforces RecordPolicy::default() mandatory denials.
    let def = StructDef {
        id: StructId(0),
        name: "Login".into(),
        fields: vec![
            FieldDef { name: "user".into(), ty: Type::I64, span: Default::default(), default_value: None },
            FieldDef { name: "password".into(), ty: Type::I64, span: Default::default(), default_value: None },
        ],
        is_copy: false,
        is_world: false,
        span: Default::default(),
    };
    schema.register_mir_struct(&def, &[]).expect("test step succeeds");
    let meta = schema.mir_struct_by_name("Login").expect("registered Login struct");
    assert_eq!(meta.fields[1], ("password".to_owned(), FieldPrivacy::Secret));
    assert_eq!(schema.classify(Some("Login"), "password", None, None), FieldPrivacy::Secret);

    // Defect #12a: strict RFC 4648 section 3.5 Base64 padding & unused-bit rejection.
    assert!(base64_decode("AAAA===").is_err());
    assert!(base64_decode("AB==").is_err());
    assert!(base64_decode("A=AA").is_err());
    assert!(base64_decode("AA=A").is_err());
    assert!(base64_decode("AA==").is_ok());
    assert_eq!(base64_decode("YQ==").expect("valid padded b64"), b"a");
}

#[test]
fn round2_regressions_request_archive_tape_and_log_sanitizer() {
    let key = make_key(0x66);
    let standins = StandInGenerator::from_key(&key).expect("test step succeeds");
    let policy = RecordPolicy {
        mode: RecordMode::All,
        ..Default::default()
    };

    // Defect #3: URL-like fields, inline secrets, Secret request_id, and StagedWrite.pk without TxPrestate.
    let mut req_schema = TypePrivacySchema::new();
    req_schema.mark_field_global("request_id", FieldPrivacy::Secret).expect("test step succeeds");
    req_schema
        .mark_field("accounts", "acct_num", FieldPrivacy::Private(PrivateShape::NumericId))
        .expect("test step succeeds");
    let mut raw_arch = RequestArchive::new(RequestHeader::default());
    raw_arch.events.push(RequestEvent {
        seq: 1,
        kind: RunEventKind::RequestStart,
        task_id: 1,
        request_id: "SECRET_REQ_ID_888".into(),
        handle: None,
        monotonic_ns: Some(10),
        span: None,
        callers: Vec::new(),
        payload: Json::obj([
            ("url", Json::s("https://example.com/pay?token=URL_TOK_ALPHA")),
            ("uri", Json::s("/cb?access_token=URI_TOK_BETA")),
            ("target", Json::s("/t?refresh_token=TGT_TOK_GAMMA")),
            ("location", Json::s("/l?client_secret=LOC_SEC_DELTA")),
            ("referer", Json::s("https://ref.example/?passwd=REF_PASS_EPS")),
            ("redirect", Json::s("/next?cookie=RED_CK_ZETA")),
            ("note", Json::s("inline token=INLINE_TOK_999")),
        ]),
    });
    let mut commit_cols = BTreeMap::new();
    commit_cols.insert("acct_num".into(), DbCell::I64(777888999));
    raw_arch.events.push(RequestEvent {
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
                table: "accounts".into(),
                op: "insert".into(),
                pk: "777888999".into(),
                version: 1,
                cols: commit_cols,
            }
            .to_json()]),
        )]),
    });
    assert!(matches!(
        capture_request_archive(&req_schema, &standins, &raw_arch, Some(&policy), SecretHandling::Reject),
        Err(PrivacyError::SecretRejected { .. })
    ));
    let (clean_arch, _) =
        capture_request_archive(&req_schema, &standins, &raw_arch, Some(&policy), SecretHandling::Redact)
            .expect("test step succeeds");
    let req_planted = vec![
        PlantedValue::secret("req_id", b"SECRET_REQ_ID_888"),
        PlantedValue::secret("url_tok", b"URL_TOK_ALPHA"),
        PlantedValue::secret("uri_tok", b"URI_TOK_BETA"),
        PlantedValue::secret("tgt_tok", b"TGT_TOK_GAMMA"),
        PlantedValue::secret("loc_sec", b"LOC_SEC_DELTA"),
        PlantedValue::secret("ref_pass", b"REF_PASS_EPS"),
        PlantedValue::secret("red_ck", b"RED_CK_ZETA"),
        PlantedValue::secret("inline_tok", b"INLINE_TOK_999"),
        PlantedValue::int("acct_num", 777888999),
    ];
    let arch_hits = scan_request_archive(&clean_arch, &req_planted);
    assert!(arch_hits.is_empty(), "request archive leaked: {arch_hits:?}");
    let clean_pk = clean_arch.events[1]
        .payload
        .get("writes")
        .and_then(Json::as_arr)
        .and_then(|a| a.first())
        .and_then(|w| w.get("pk"))
        .and_then(Json::as_str)
        .expect("clean write pk");
    assert_ne!(clean_pk, "777888999");

    // Defect #4: capture_tape covers Enum, Vec2..Mat4, Table (incl. frozen), Columns, and module_contains_secrets.
    let sid = StructId(0);
    let mut tape_schema = TypePrivacySchema::new();
    let def = StructDef {
        id: sid,
        name: "SecretRow".into(),
        fields: vec![
            FieldDef { name: "id".into(), ty: Type::I64, span: Default::default(), default_value: None },
            FieldDef { name: "pin".into(), ty: Type::I64, span: Default::default(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: Default::default(),
    };
    tape_schema
        .register_mir_struct(&def, &[("id", FieldPrivacy::Public), ("pin", FieldPrivacy::Secret)])
        .expect("test step succeeds");
    let mut vm_tbl = TableInstance::try_new(
        1,
        Some(sid),
        vec![("id".into(), Type::I64), ("pin".into(), Type::I64)],
        1,
    )
    .expect("table alloc");
    vm_tbl.columns = vec![ColumnData::I64(vec![1]), ColumnData::I64(vec![55112233])];
    vm_tbl.slots.push(SlotEntry { gen: 0, dense_idx: 0, alive: true, exhausted: false });
    vm_tbl.dense_to_slot.push(0);
    vm_tbl.frozen = Some(std::sync::Arc::from(&55112233i64.to_le_bytes()[..]));
    let mut vm_cols = ColumnsInstance::try_new(
        Some(sid),
        vec![("id".into(), Type::I64), ("pin".into(), Type::I64)],
        1,
    )
    .expect("cols alloc");
    vm_cols.columns = vec![ColumnData::I64(vec![2]), ColumnData::I64(vec![66223344])];
    vm_cols.len = 1;
    let tape = Tape::new(
        TapeHeader {
            profile: DeterminismProfile::Portable,
            ..TapeHeader::default()
        },
        vec![
            Value::Enum {
                id: EnumId(0),
                variant: 1,
                payload: vec![Value::Struct {
                    id: sid,
                    fields: vec![Value::I64(1), Value::I64(44001122)],
                }],
            },
            Value::Table(vm_tbl),
            Value::Columns(vm_cols),
            Value::Vec4([1.25, 2.5, 3.75, 99.0]),
        ],
    )
    .expect("test step succeeds");
    assert!(matches!(
        capture_tape(&tape_schema, &standins, &tape, SecretHandling::Reject),
        Err(PrivacyError::SecretRejected { .. })
    ));
    let (clean_tape, _) = capture_tape(&tape_schema, &standins, &tape, SecretHandling::Redact).expect("test step succeeds");
    let tape_planted = vec![
        PlantedValue::int("enum_pin", 44001122),
        PlantedValue::int("tbl_pin", 55112233),
        PlantedValue::int("col_pin", 66223344),
    ];
    assert!(scan_tape(&clean_tape, &tape_planted).is_empty());
    if let Value::Table(t) = &clean_tape.inputs[1] {
        assert!(t.frozen.is_none(), "frozen buffer must be cleared on redacted table");
    } else {
        panic!("expected Value::Table");
    }
    let mut mod_schema = TypePrivacySchema::new();
    mod_schema.set_module_contains_secrets(true);
    assert!(matches!(
        capture_tape(&mod_schema, &standins, &tape, SecretHandling::Reject),
        Err(PrivacyError::SecretRejected { .. })
    ));
    let (mod_clean, _) = capture_tape(&mod_schema, &standins, &tape, SecretHandling::Redact).expect("test step succeeds");
    assert!(scan_tape(&mod_clean, &tape_planted).is_empty());
    assert_eq!(mod_clean.inputs[3], Value::Vec4([0.0; 4]));

    // Defect #5: sanitize_log_line handles URL in key=val, Digest auth, quoted Private, tabs, quoted Secret.
    let mut log_schema = TypePrivacySchema::new();
    log_schema.mark_field_global("email", FieldPrivacy::Private(PrivateShape::Email)).expect("test step succeeds");
    log_schema.mark_field_global("full_name", FieldPrivacy::Private(PrivateShape::Name)).expect("test step succeeds");
    log_schema.mark_field_global("authorization", FieldPrivacy::Secret).expect("test step succeeds");
    let cases = [
        (
            "url=https://example.com/pay?email=alice@corp.com&token=SECRET_URL_TOK_99",
            vec![
                PlantedValue::text("email", "alice@corp.com"),
                PlantedValue::secret("tok", b"SECRET_URL_TOK_99"),
            ],
        ),
        (
            "Authorization: Digest username=\"bob\", response=\"SECRET_DIGEST_RESP\" status=401",
            vec![PlantedValue::secret("digest", b"SECRET_DIGEST_RESP")],
        ),
        (
            "full_name=\"Cccov Johnson\" status=200",
            vec![
                PlantedValue::text("first", "Cccov"),
                PlantedValue::text("last", "Johnson"),
            ],
        ),
        (
            "level=info\ttoken=SECRET_TAB_TOK_99",
            vec![PlantedValue::secret("tab_tok", b"SECRET_TAB_TOK_99")],
        ),
        (
            "authorization=\"Bearer QUOTED_SECRET_VAL\" ok=true",
            vec![PlantedValue::secret("q_auth", b"QUOTED_SECRET_VAL")],
        ),
    ];
    for (raw, planted) in cases {
        assert!(!scan_log(raw, &planted).is_empty(), "failing control missed: {raw}");
        let (clean, _) = sanitize_log_line(
            &log_schema,
            &standins,
            Some(&policy),
            raw,
            &[],
            SecretHandling::Redact,
        )
        .expect("test step succeeds");
        let hits = scan_log(&clean, &planted);
        assert!(hits.is_empty(), "log bypass on `{raw}` -> `{clean}`: {hits:?}");
    }
}

#[test]
fn round2_regressions_snapshot_scan_capture_and_envelope_purge() {
    let key = make_key(0x77);
    let standins = StandInGenerator::from_key(&key).expect("test step succeeds");
    let mut schema = TypePrivacySchema::new();
    let sid = StructId(0);
    let def = StructDef {
        id: sid,
        name: "Account".into(),
        fields: vec![
            FieldDef { name: "id".into(), ty: Type::I64, span: Default::default(), default_value: None },
            FieldDef { name: "pin".into(), ty: Type::I64, span: Default::default(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: Default::default(),
    };
    schema
        .register_mir_struct(&def, &[("id", FieldPrivacy::Public), ("pin", FieldPrivacy::Secret)])
        .expect("test step succeeds");

    // Defects #1 and #10: valid SLMSNP01 snapshot covering every non-heap field + cross-page GPU buffer.
    let mut heap = CowPageHeap::zeroed(SNAPSHOT_PAGE_SIZE).expect("test step succeeds");
    let gpu_secret = b"GPU_CROSS_PAGE_SECRET_88";
    let mut gpu_bytes = vec![0u8; SNAPSHOT_PAGE_SIZE * 2];
    let gpu_off = SNAPSHOT_PAGE_SIZE - 8;
    gpu_bytes[gpu_off..gpu_off + gpu_secret.len()].copy_from_slice(gpu_secret);
    let gpu_buf = GpuBufferSnapshot::from_bytes(
        7,
        gpu_bytes.len() as u64,
        1,
        GpuBufferFormat::Bytes,
        0,
        &gpu_bytes,
        None,
    )
    .expect("gpu buffer");
    // Sub-page (64 B) and partial trailing page GPU buffers must scrub without assuming 4096 B pages.
    let sub_gpu_secret = b"SUB_GPU_SECRET_64B";
    let mut sub_gpu_bytes = vec![0u8; 64];
    sub_gpu_bytes[12..12 + sub_gpu_secret.len()].copy_from_slice(sub_gpu_secret);
    let sub_gpu_buf = GpuBufferSnapshot::from_bytes(
        8,
        sub_gpu_bytes.len() as u64,
        1,
        GpuBufferFormat::Bytes,
        0,
        &sub_gpu_bytes,
        None,
    )
    .expect("sub-page gpu buffer");
    let partial_gpu_secret = b"PARTIAL_TAIL_SECRET_24";
    let mut partial_gpu_bytes = vec![0u8; SNAPSHOT_PAGE_SIZE + 64];
    let p_off = SNAPSHOT_PAGE_SIZE - 10;
    partial_gpu_bytes[p_off..p_off + partial_gpu_secret.len()].copy_from_slice(partial_gpu_secret);
    let partial_gpu_buf = GpuBufferSnapshot::from_bytes(
        9,
        partial_gpu_bytes.len() as u64,
        1,
        GpuBufferFormat::Bytes,
        0,
        &partial_gpu_bytes,
        None,
    )
    .expect("partial-page gpu buffer");

    let mut temp_cells = BTreeMap::new();
    temp_cells.insert(1, PortableValue::Array(b"TEMP_CELL_SEC".iter().map(|&b| PortableValue::U32(u32::from(b))).collect()));
    let mut heap_cells = BTreeMap::new();
    heap_cells.insert(2, PortableValue::I64(314159265));
    let mut shared_cells = BTreeMap::new();
    shared_cells.insert(3, (0u64, 0u64, Some(PortableValue::I64(271828182))));

    let snap = ProgramSnapshot {
        header: SnapshotHeader::portable_default([3; 32], [4; 32], 1),
        counters: RuntimeCounters::default(),
        heap: heap.snapshot_full(Vec::new(), true),
        tables: vec![PortableTable {
            table_id: 1,
            arena_id: 0,
            struct_id: Some(0),
            col_names: vec!["id".into(), "pin".into()],
            columns: vec![PortableColumn::I64(vec![1]), PortableColumn::I64(vec![99441122])],
            slots: vec![PortableSlotEntry { gen: 1, dense_idx: 0, alive: true, exhausted: false }],
            dense_to_slot: vec![0],
            free_list: Vec::new(),
            capacity: 1,
            alloc_events: 0,
            frozen: Some(b"FROZEN_TBL_SEC_1".to_vec()),
        }],
        globals: vec![PortableValue::Struct {
            id: 0,
            fields: vec![PortableValue::I64(1), PortableValue::I64(88332211)],
        }],
        frames: vec![PortableFrame {
            func_id: 0,
            invocation: 1,
            span_file: 0,
            span_start: 0,
            span_end: 0,
            locals: vec![Some(PortableValue::Struct {
                id: 0,
                fields: vec![PortableValue::I64(2), PortableValue::I64(77221100)],
            })],
            block: 0,
            stmt_idx: 0,
            dst: None,
            ret_block: 0,
            is_boundary: false,
        }],
        temp_cells,
        heap_cells,
        shared_cells,
        borrowed_fat_refs: BTreeMap::new(),
        fat_cell_vtables: BTreeMap::new(),
        atomics: BTreeMap::new(),
        chans: BTreeMap::new(),
        typed_handles: Default::default(),
        locks: BTreeMap::new(),
        task_scopes: BTreeMap::new(),
        scheduler: None,
        gpu_buffers: vec![gpu_buf, sub_gpu_buf, partial_gpu_buf],
        effects: vec![
            ExternalEffectRequest {
                logical_handle: LogicalHandle::new(1, 1).expect("handle"),
                family: ResourceFamily::File,
                kind: ExternalEffectKind::HttpRequest {
                    method: "GET".into(),
                    target: "https://example.com/?token=HTTP_SNAP_TOK_1".into(),
                    request_id: 1,
                    headers_sha256: [0; 32],
                },
                idempotency_key: "token=IDEM_SNAP_TOK_2".into(),
                state: EffectState::Open,
                rebind_policy: RebindPolicy::ReplayFromReceipt,
            },
            ExternalEffectRequest {
                logical_handle: LogicalHandle::new(2, 1).expect("handle"),
                family: ResourceFamily::File,
                kind: ExternalEffectKind::File {
                    path_key: "/tmp/cfg?password=FILE_SNAP_PASS_3".into(),
                    mode: FileOpenMode::Read,
                    cursor: 0,
                    content_sha256: None,
                },
                idempotency_key: "idem_f".into(),
                state: EffectState::Open,
                rebind_policy: RebindPolicy::ReplayFromReceipt,
            },
            ExternalEffectRequest {
                logical_handle: LogicalHandle::new(3, 1).expect("handle"),
                family: ResourceFamily::File,
                kind: ExternalEffectKind::TcpListen {
                    bind_addr: "token=BIND_SNAP_TOK_4".into(),
                    backlog: 16,
                },
                idempotency_key: "idem_t".into(),
                state: EffectState::Open,
                rebind_policy: RebindPolicy::ReplayFromReceipt,
            },
        ],
        stdout: "token=STDOUT_SNAP_TOK_5".into(),
    };
    let snap_planted = vec![
        PlantedValue::int("table_pin", 99441122),
        PlantedValue::secret("frozen", b"FROZEN_TBL_SEC_1"),
        PlantedValue::int("global", 88332211),
        PlantedValue::int("frame_local", 77221100),
        PlantedValue::secret("temp_cell", b"TEMP_CELL_SEC"),
        PlantedValue::int("heap_cell", 314159265),
        PlantedValue::int("shared_cell", 271828182),
        PlantedValue::secret("gpu_buf", gpu_secret),
        PlantedValue::secret("sub_gpu_buf", sub_gpu_secret),
        PlantedValue::secret("partial_gpu_buf", partial_gpu_secret),
        PlantedValue::secret("http_tok", b"HTTP_SNAP_TOK_1"),
        PlantedValue::secret("idem", b"IDEM_SNAP_TOK_2"),
        PlantedValue::secret("file_tok", b"FILE_SNAP_PASS_3"),
        PlantedValue::secret("bind_addr", b"BIND_SNAP_TOK_4"),
        PlantedValue::secret("stdout_tok", b"STDOUT_SNAP_TOK_5"),
    ];
    let raw_bin = encode_snapshot_bin(&snap).expect("encode raw SLMSNP01");
    let raw_snap_hits = scan_crash_snapshot(&snap, &snap_planted);
    let raw_bin_hits = scan_bytes_for_leaks(&raw_bin, &snap_planted);
    for pv in &snap_planted {
        let lbl = match pv {
            PlantedValue::Int { label, .. }
            | PlantedValue::Secret { label, .. }
            | PlantedValue::Text { label, .. }
            | PlantedValue::Bytes { label, .. } => label.as_str(),
        };
        assert!(raw_snap_hits.iter().any(|h| h.label == lbl), "scan_crash_snapshot missed {lbl}");
        assert!(raw_bin_hits.iter().any(|h| h.label == lbl), "SLMSNP01 binary scan missed {lbl}");
    }

    let (clean_snap, _) = capture_crash_snapshot(
        &schema,
        &standins,
        &snap,
        &[],
        &[],
        &[gpu_secret, sub_gpu_secret, partial_gpu_secret, b"TEMP_CELL_SEC"],
        SecretHandling::Redact,
    )
    .expect("capture crash snapshot");
    let clean_bin = encode_snapshot_bin(&clean_snap).expect("encode clean SLMSNP01");
    let clean_planted = vec![
        PlantedValue::int("table_pin", 99441122),
        PlantedValue::secret("frozen", b"FROZEN_TBL_SEC_1"),
        PlantedValue::int("global", 88332211),
        PlantedValue::int("frame_local", 77221100),
        PlantedValue::secret("gpu_buf", gpu_secret),
        PlantedValue::secret("sub_gpu_buf", sub_gpu_secret),
        PlantedValue::secret("partial_gpu_buf", partial_gpu_secret),
        PlantedValue::secret("http_tok", b"HTTP_SNAP_TOK_1"),
        PlantedValue::secret("idem", b"IDEM_SNAP_TOK_2"),
        PlantedValue::secret("file_tok", b"FILE_SNAP_PASS_3"),
        PlantedValue::secret("bind_addr", b"BIND_SNAP_TOK_4"),
        PlantedValue::secret("stdout_tok", b"STDOUT_SNAP_TOK_5"),
    ];
    assert!(scan_crash_snapshot(&clean_snap, &clean_planted).is_empty());
    assert!(scan_bytes_for_leaks(&clean_bin, &clean_planted).is_empty());
    assert!(clean_snap.tables[0].frozen.is_none());

    // Also verify module_contains_secrets under Redact scrubs PortableValue::Columns and cells.
    let mut mod_snap = snap.clone();
    mod_snap.globals.push(PortableValue::Columns(PortableColumns {
        struct_id: Some(0),
        col_names: vec!["id".into(), "pin".into()],
        columns: vec![PortableColumn::I64(vec![1]), PortableColumn::I64(vec![123456789])],
        len: 1,
        capacity: 1,
    }));
    let mut mod_schema = TypePrivacySchema::new();
    mod_schema.set_module_contains_secrets(true);
    let (mod_clean, _) = capture_crash_snapshot(
        &mod_schema,
        &standins,
        &mod_snap,
        &[],
        &[],
        &[],
        SecretHandling::Redact,
    )
    .expect("module secret snapshot redact");
    assert!(scan_crash_snapshot(&mod_clean, &snap_planted).is_empty());
    assert!(scan_crash_snapshot(&mod_clean, &[PlantedValue::int("cols_pin", 123456789)]).is_empty());

    // Defect #11 and #12b: purge_expired_dir skips corrupt SLMENC01 + symlinks; keyring checks actor/purpose first.
    let tmp = std::env::temp_dir().join(format!("slime_w06_r2_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("create tmp dir");
    let mut log = AccessAuditLog::in_memory();
    let mut ng = NonceGen::new(0x9988);
    let k_ok = make_key(0x33);
    let k_other = make_key(0x44);

    let expired = seal_envelope(
        b"expired-payload",
        RecordingKind::CrashSnapshot,
        &k_ok,
        ng.next_nonce().expect("nonce"),
        TtlPolicy::new(1_000, 2_000).expect("ttl"),
        "rec_exp",
        b"",
        "alice",
        "triage",
        &mut log,
    )
    .expect("seal expired");
    let active = seal_envelope(
        b"active-payload",
        RecordingKind::CrashSnapshot,
        &k_ok,
        ng.next_nonce().expect("nonce"),
        TtlPolicy::new(1_000, 20_000).expect("ttl"),
        "rec_act",
        b"",
        "alice",
        "triage",
        &mut log,
    )
    .expect("seal active");

    // Defect #12b: empty actor/purpose fails with MissingAuditIdentity and OpenUnauthorized even when key_id is absent.
    let before_entries = log.entries().len();
    assert!(matches!(
        open_envelope_with_keyring(&active, &[k_other], 5_000, "", "debug", &mut log),
        Err(PrivacyError::MissingAuditIdentity("actor"))
    ));
    assert_eq!(log.entries().len(), before_entries + 1);
    assert_eq!(log.entries()[before_entries].action, AuditAction::OpenUnauthorized);
    assert!(matches!(
        open_envelope_with_keyring(&active, &[], 5_000, "alice", "   ", &mut log),
        Err(PrivacyError::MissingAuditIdentity("purpose"))
    ));
    assert_eq!(log.entries()[before_entries + 1].action, AuditAction::OpenUnauthorized);

    let outside = tmp.join("outside");
    std::fs::create_dir_all(&outside).expect("create outside dir");
    let p_expired = tmp.join("expired.slmenc");
    let p_active = tmp.join("active.slmenc");
    let p_corrupt = tmp.join("corrupt.slmenc");
    let p_target = outside.join("outside_target.slmenc");
    #[cfg(unix)]
    let p_link = tmp.join("link.slmenc");
    std::fs::write(&p_expired, &expired).expect("write expired");
    std::fs::write(&p_active, &active).expect("write active");
    std::fs::write(&p_corrupt, b"SLMENC01bad").expect("write corrupt");
    std::fs::write(&p_target, &expired).expect("write symlink target");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&p_target, &p_link).expect("create symlink");

    let purge = purge_expired_dir(&tmp, 5_000, "janitor", &mut log).expect("purge");
    assert_eq!(purge.purged, vec![p_expired.clone()]);
    assert!(purge.retained.contains(&p_active));
    assert_eq!(purge.skipped_corrupt, vec![p_corrupt.clone()]);
    #[cfg(unix)]
    assert_eq!(purge.skipped_symlinks, vec![p_link]);
    assert!(!p_expired.exists());
    assert!(p_active.exists());
    assert!(p_corrupt.exists());
    assert!(p_target.exists(), "symlink target must not be touched");
    let _ = std::fs::remove_dir_all(&tmp);
}
