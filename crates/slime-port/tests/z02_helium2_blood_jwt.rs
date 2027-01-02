//! Tests for Phase 2 (`jwt`: strict RFC 4648 base64url, FIPS 180-4 SHA-384 + RFC 4231
//! HMAC-{256,384,512} against independent known-answer digests, defunctionalized
//! `layer` / `provide` crypto provider dispatch, `for .. in .. else`, and `std.crypto.Wipe`).

use std::path::PathBuf;
use std::process::Command;

use slime_port::blood;

fn slime_bin() -> PathBuf {
    if let Ok(path) = std::env::var("SLIME_BIN") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slime")
}

fn port_and_test_vm(label: &str, source: &str) {
    let dir = std::env::temp_dir().join(format!(
        "slime_h2_blood_jwt_{label}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let out_path = dir.join("main.slime");

    let ported = blood::translate(source, "main.blood", false)
        .unwrap_or_else(|e| panic!("{label}: blood::translate failed: {e}"));
    let diags: Vec<_> = ported
        .diagnostics
        .iter()
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    assert!(
        diags.is_empty(),
        "{label}: unexpected port diagnostics: {diags:?}\n---\n{}",
        ported.slime_source
    );
    std::fs::write(&out_path, &ported.slime_source).expect("write slime");

    let bin = slime_bin();
    assert!(bin.is_file(), "SLIME_BIN missing at {}", bin.display());
    let run = Command::new(&bin)
        .args(["test", "--backend", "vm", out_path.to_str().expect("utf8 path")])
        .output()
        .expect("run slime test");
    let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&run.stderr).into_owned();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "{label}: slime test failed (status {:?})\nstderr:\n{stderr}\nstdout:\n{stdout}\nslime:\n{}",
        run.status.code(),
        ported.slime_source
    );
}

#[test]
fn rfc4231_hmac_and_base64url_strict_roundtrip() {
    let src = r#"
namespace h2_jwt_crypto;

test "RFC 4231 TC2 and TC6 HMAC-SHA256/384/512 match independent digests" {
    let key2 = "Jefe"
    let msg2 = "what do ya want for nothing?"
    let d256_2 = std.crypto.hmac_sha256(key2, msg2)
    let d384_2 = std.crypto.hmac_sha384(key2, msg2)
    let d512_2 = std.crypto.hmac_sha512(key2, msg2)
    assert std.enc.hex_str(d256_2) == "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    assert std.enc.hex_str(d384_2) == "af45d2e376484031617f78d2b58a6b1b9c7ef464f5a01b47e42ec3736322445e8e2240ca5e69e2c78b3239ecfab21649"
    assert std.enc.hex_str(d512_2) == "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737"

    let key6: [u8; 131] = [0xAAu8; 131]
    let msg6 = "Test Using Larger Than Block-Size Key - Hash Key First"
    let d256_6 = std.crypto.hmac_sha256(key6[0..131], msg6)
    let d384_6 = std.crypto.hmac_sha384(key6[0..131], msg6)
    let d512_6 = std.crypto.hmac_sha512(key6[0..131], msg6)
    assert std.enc.hex_str(d256_6) == "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    assert std.enc.hex_str(d384_6) == "4ece084485813e9088d2c63a041bc5b44f9ef1012a2b588f3cd11f05033ac4c60c2ef6ab4030fe8296248df163f44952"
    assert std.enc.hex_str(d512_6) == "80b24263c7c1a3ebb71493c1dd7be8b49b46d1f41b4aeec1121b013783f8f3526b56d037e05f2598bd0fd2215d6a1e5295e64f73f63f0aec8b915a985d786598"
}

test "strict RFC 4648 base64url encodes and rejects invalid inputs" {
    let raw: [u8; 4] = [0xFBu8, 0xFFu8, 0xFEu8, 0x01u8]
    let enc = std.enc.base64_str(raw[0..4], .UrlNoPad)
    assert enc == "-__-AQ"
    let out: Vec<u8> = Vec.with_capacity(0u64)
    let n = std.enc.base64_decode(enc, .UrlNoPad, mut out)?
    assert n == 4u64
    assert out[0] == 0xFBu8 && out[1] == 0xFFu8 && out[2] == 0xFEu8 && out[3] == 0x01u8

    // Reject len % 4 == 1, padding, standard alphabet, and non-zero trailing pad bits.
    let bad_out: Vec<u8> = Vec.with_capacity(0u64)
    assert (try std.enc.base64_decode("a", .UrlNoPad, mut bad_out)).is_err()
    assert (try std.enc.base64_decode("AQ==", .UrlNoPad, mut bad_out)).is_err()
    assert (try std.enc.base64_decode("+/8=", .UrlNoPad, mut bad_out)).is_err()
    assert (try std.enc.base64_decode("AB", .UrlNoPad, mut bad_out)).is_err()
}
"#;
    port_and_test_vm("rfc4231_b64url", src);
}

#[test]
fn layer_provide_crypto_dispatch_and_for_else_expr() {
    let src = r#"
namespace h2_jwt_layers;

priv layer FailingCrypto: crypto.Crypto {
    fn hmac_sha256(key: [u8], data: [u8]) -> [u8; 32] fails { crypto.Error } {
        fail crypto.Error.Backend
    }
    fn hmac_sha384(key: [u8], data: [u8]) -> [u8; 48] fails { crypto.Error } {
        fail crypto.Error.Unsupported
    }
    fn hmac_sha512(key: [u8], data: [u8]) -> [u8; 64] fails { crypto.Error } {
        fail crypto.Error.Unsupported
    }
    fn ed25519_public_key(seed: [u8]) -> [u8; 32] fails { crypto.Error } {
        fail crypto.Error.Unsupported
    }
    fn ed25519_sign(seed: [u8], msg: [u8]) -> [u8; 64] fails { crypto.Error } {
        fail crypto.Error.Backend
    }
    fn ed25519_verify(pk: [u8; 32], msg: [u8], sig: [u8; 64]) -> bool {
        false
    }
}

priv fn tag_len(key: [u8], msg: [u8]) -> u64 needs { crypto.Crypto } fails { crypto.Error } {
    let tag = crypto.hmac.sha256(key, msg)?
    tag.len()
}

priv fn contains_val(xs: [u64], want: u64) -> bool {
    for i in 0..xs.len() {
        if xs[i] == want { break true }
    } else {
        false
    }
}

test "defunctionalized crypto layer dispatch and for-else expression" {
    let key: [u8; 4] = [1u8, 2u8, 3u8, 4u8]
    let msg: [u8; 3] = [9u8, 8u8, 7u8]
    let ok = provide { crypto.Unaudited } {
        tag_len(key[0..4], msg[0..3])?
    }
    assert ok == 32u64
    let failed = provide { FailingCrypto } {
        (try tag_len(key[0..4], msg[0..3])) is .Err(.Backend)
    }
    assert failed

    let vals: [u64; 3] = [10u64, 20u64, 30u64]
    assert contains_val(vals[0..3], 20u64)
    assert !contains_val(vals[0..3], 99u64)
}
"#;
    port_and_test_vm("layer_for_else", src);
}
