#![allow(clippy::unwrap_used, missing_docs)]

use slime_mir::opt::{
    const_arg_key, parse_const_arg_key, run_pipeline_checked, sha256_hex, OptMode, ProfileData,
};
use slime_mir::opt_verify::VerifyConfig;
use slime_mir::*;

#[test]
fn sha256_matches_nist_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn profile_identity_is_reproducible_and_tamper_evident() {
    let mut a = ProfileData::new("x86_64-unknown-linux-gnu", "0.0.10");
    a.record_func("main", 100);
    a.record_func("helper", 50);
    a.record_block("helper", 0, 50);
    a.record_block("helper", 1, 0);
    a.record_edge("helper", 0, 1, 0);
    a.record_const_arg("helper", 0, const_arg_key(&ConstValue::F32(0.0)).unwrap(), 30);
    a.record_const_arg("helper", 0, const_arg_key(&ConstValue::F32(-0.0)).unwrap(), 20);

    // Build identical profile in reverse insertion order.
    let mut b = ProfileData::new("x86_64-unknown-linux-gnu", "0.0.10");
    b.record_const_arg("helper", 0, const_arg_key(&ConstValue::F32(-0.0)).unwrap(), 20);
    b.record_const_arg("helper", 0, const_arg_key(&ConstValue::F32(0.0)).unwrap(), 30);
    b.record_edge("helper", 0, 1, 0);
    b.record_block("helper", 1, 0);
    b.record_block("helper", 0, 50);
    b.record_func("helper", 50);
    b.record_func("main", 100);

    let id_a = a.identity();
    let id_b = b.identity();
    assert_eq!(id_a, id_b);
    assert_eq!(a.encode_text(), b.encode_text());

    let encoded = a.encode_text();
    let decoded = ProfileData::decode_text(&encoded).expect("valid round-trip");
    assert_eq!(decoded, a);
    assert!(decoded.verify_identity(&id_a));

    // Tamper with a single hit count without updating header sha256.
    let tampered_hit = encoded.replace("fn helper 50", "fn helper 51");
    assert!(ProfileData::decode_text(&tampered_hit).is_err());

    // Tamper with target triple.
    let tampered_target = encoded.replace("x86_64-unknown-linux-gnu", "aarch64-apple-darwin");
    assert!(ProfileData::decode_text(&tampered_target).is_err());

    // Duplicate entry rejected.
    let dup = format!("{encoded}fn main 1\n");
    assert!(ProfileData::decode_text(&dup).is_err());

    // Wrong schema version rejected.
    let bad_ver = encoded.replace("v1\n", "v99\n");
    assert!(ProfileData::decode_text(&bad_ver).is_err());

    // Malformed trailing line rejected.
    let trailing = format!("{encoded}garbage line\n");
    assert!(ProfileData::decode_text(&trailing).is_err());
}

#[test]
fn const_arg_keys_preserve_exact_float_bit_patterns() {
    let pz = const_arg_key(&ConstValue::F32(0.0)).unwrap();
    let nz = const_arg_key(&ConstValue::F32(-0.0)).unwrap();
    let nan1 = const_arg_key(&ConstValue::F32(f32::from_bits(0x7fc0_0001))).unwrap();
    let nan2 = const_arg_key(&ConstValue::F32(f32::from_bits(0x7fc0_0002))).unwrap();
    assert_ne!(pz, nz);
    assert_ne!(nan1, nan2);
    assert_eq!(parse_const_arg_key(&pz), Some(ConstValue::F32(0.0)));
    assert_eq!(parse_const_arg_key(&nz), Some(ConstValue::F32(-0.0)));
    assert_eq!(
        parse_const_arg_key(&nan1),
        Some(ConstValue::F32(f32::from_bits(0x7fc0_0001)))
    );
    assert_eq!(
        parse_const_arg_key(&nan2),
        Some(ConstValue::F32(f32::from_bits(0x7fc0_0002)))
    );
    // Reject non-canonical float hex keys (short, uppercase, signed).
    for bad in [
        "f32:0x1",
        "f32:0x0000000A",
        "f32:0x+0000001",
        "f32:0x000000001",
        "f64:0x1",
        "f64:0x000000000000000F",
        "f64:0x00000000000000001",
    ] {
        assert_eq!(parse_const_arg_key(bad), None, "must reject non-canonical key `{bad}`");
    }
}

#[test]
fn pipeline_records_profile_identity_across_modes() {
    let mut base = Module::new("pgo_modes");
    let mut f = Function::new("id", Type::I32, Span::synthetic());
    let x = f.add_param("x", Type::I32, false, Span::synthetic());
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span: Span::synthetic(),
    });
    base.add_function(f);

    let r_speed = run_pipeline_checked(&mut base.clone(), &OptMode::Speed, &VerifyConfig::default()).unwrap();
    let r_size = run_pipeline_checked(&mut base.clone(), &OptMode::Size, &VerifyConfig::default()).unwrap();
    assert!(r_speed.profile_identity.is_none());
    assert!(r_size.profile_identity.is_none());
    assert_eq!(r_speed.mode, "speed");
    assert_eq!(r_size.mode, "size");

    let mut p = ProfileData::new("x86_64-unknown-linux-gnu", "0.0.10");
    p.record_func("id", 500);
    let expected = p.identity();
    let r_pgo = run_pipeline_checked(&mut base, &OptMode::ProfileGuided(p), &VerifyConfig::default()).unwrap();
    assert_eq!(r_pgo.profile_identity, Some(expected));
    assert_eq!(r_pgo.mode, "profile-guided");
    assert!(r_pgo.to_json().contains(&r_pgo.profile_identity.unwrap().sha256));
}
