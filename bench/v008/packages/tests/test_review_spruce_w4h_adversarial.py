"""Blind adversarial review tests for PR #592 (Wave 4H Q06: 15 zero-grant packages)."""

from __future__ import annotations

import base64
import hashlib
import hmac
import os
import pathlib
import shutil
import subprocess
import tempfile
import time
import unittest

REPO = pathlib.Path(__file__).resolve().parents[4]


def find_slime_bin() -> pathlib.Path:
    env = os.environ.get("SLIME_BIN")
    if env:
        p = pathlib.Path(env)
        if p.is_file():
            return p
    for cand in [
        REPO / "target/release/slime",
        REPO / "target/debug/slime",
    ]:
        if cand.is_file():
            return cand
    found = shutil.which("slime")
    if found:
        return pathlib.Path(found)
    raise unittest.SkipTest("slime binary not available (set SLIME_BIN)")


def b64u(raw: bytes) -> str:
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode("ascii")


class ReviewSpruceW4HAdversarialTests(unittest.TestCase):
    def test_security_oracle_and_edge_cases_live(self) -> None:
        slime_bin = find_slime_bin()
        # Independent Python HMAC-SHA256 JWT oracle.
        py_hdr = b'{"alg":"HS256","typ":"JWT"}'
        py_pay = b'{"sub":"spruce","exp":4000}'
        signing = f"{b64u(py_hdr)}.{b64u(py_pay)}".encode("ascii")
        py_sig = hmac.new(b"oracle-key-42", signing, hashlib.sha256).digest()
        py_jwt = f"{signing.decode('ascii')}.{b64u(py_sig)}"

        # Forged headers signed with HMAC-SHA256 that must still fail verification.
        forged_dup = f"{b64u(b'{\"alg\":\"RS256\",\"alg\":\"HS256\"}')}.{b64u(py_pay)}".encode("ascii")
        forged_dup_jwt = f"{forged_dup.decode('ascii')}.{b64u(hmac.new(b'oracle-key-42', forged_dup, hashlib.sha256).digest())}"
        forged_spoof = f"{b64u(b'{\"alg\":\"HS384\",\"kid\":\"alg:HS256\"}')}.{b64u(py_pay)}".encode("ascii")
        forged_spoof_jwt = f"{forged_spoof.decode('ascii')}.{b64u(hmac.new(b'oracle-key-42', forged_spoof, hashlib.sha256).digest())}"
        forged_ws = f"{b64u(b'{\"alg\" : \"HS256\", \"ext\": {\"alg\": \"none\"}}')}.{b64u(py_pay)}".encode("ascii")
        forged_ws_ok_jwt = f"{forged_ws.decode('ascii')}.{b64u(hmac.new(b'oracle-key-42', forged_ws, hashlib.sha256).digest())}"

        with tempfile.TemporaryDirectory(prefix="slime-w4h-spruce-") as td:
            root = pathlib.Path(td)
            (root / "src").mkdir()
            (root / "slime.toml").write_text(
                f"""[package]
name = "w4h_spruce_check"
version = "0.1.0"
edition = "0.5"

[dependencies]
tar_zip = {{ path = "{(REPO / 'packages/tar_zip').as_posix()}" }}
markdown_ast = {{ path = "{(REPO / 'packages/markdown_ast').as_posix()}" }}
jwt_jose = {{ path = "{(REPO / 'packages/jwt_jose').as_posix()}" }}
template_engine = {{ path = "{(REPO / 'packages/template_engine').as_posix()}" }}
decimal_money = {{ path = "{(REPO / 'packages/decimal_money').as_posix()}" }}
datetime_tz = {{ path = "{(REPO / 'packages/datetime_tz').as_posix()}" }}
regex_nfa = {{ path = "{(REPO / 'packages/regex_nfa').as_posix()}" }}
xml_html = {{ path = "{(REPO / 'packages/xml_html').as_posix()}" }}
""",
                encoding="utf-8",
            )
            (root / "src/main.slime").write_text(
                f"""use tar_zip.{{parse_ustar_header, compute_checksum, write_ustar_entry}}
use markdown_ast.{{is_safe_url, render_markdown_html}}
use jwt_jose.{{verify_jwt_hs256, sign_jwt_hs256, validate_time_claims}}
use template_engine.render_template
use decimal_money.{{Money, format_decimal, div_round_half_even, parse_decimal, money_allocate}}
use datetime_tz.{{is_leap_year, parse_rfc3339, to_unix_seconds}}
use regex_nfa.{{compile_regex, nfa_is_match}}
use xml_html.decode_entities

fn eq_b(a: [u8], b: [u8]) -> bool {{
    if a.len() != b.len() {{ return false }}
    for i in 0usize..a.len() {{ if a[i] != b[i] {{ return false }} }}
    true
}}

test "jwt matches python hmac oracle and rejects forged headers and empty secret" {{
    let mut out: [u8; 128] = [0u8; 128]
    let n = verify_jwt_hs256("{py_jwt}".as_bytes(), "oracle-key-42".as_bytes(), mut out).unwrap()
    assert eq_b(out[0usize..n], "{py_pay.decode('ascii').replace('\"', '\\\"')}".as_bytes())
    assert verify_jwt_hs256("{forged_dup_jwt}".as_bytes(), "oracle-key-42".as_bytes(), mut out).is_err()
    assert verify_jwt_hs256("{forged_spoof_jwt}".as_bytes(), "oracle-key-42".as_bytes(), mut out).is_err()
    assert verify_jwt_hs256("{forged_ws_ok_jwt}".as_bytes(), "oracle-key-42".as_bytes(), mut out).is_ok()
    assert verify_jwt_hs256("{py_jwt}".as_bytes(), "wrong-key".as_bytes(), mut out).is_err()
    assert verify_jwt_hs256("{py_jwt}".as_bytes(), "".as_bytes(), mut out).is_err()
    let mut tok: [u8; 256] = [0u8; 256]
    assert sign_jwt_hs256("{py_pay.decode('ascii').replace('\"', '\\\"')}".as_bytes(), "".as_bytes(), mut tok).is_err()
    assert validate_time_claims(4000i64, 4000i64, 1000i64).is_err()
    assert validate_time_claims(999i64, 4000i64, 1000i64).is_err()
}}

test "tar rejects hardlink, symlink, fifo, prefix traversal, and short header" {{
    let mut buf: [u8; 1024] = [0u8; 1024]
    let short_h: [u8; 16] = [0u8; 16]
    assert compute_checksum(short_h).is_err()

    for tf in [49u8, 50u8, 51u8, 52u8, 54u8] {{
        let _ = write_ustar_entry("safe.txt".as_bytes(), 420u32, "a".as_bytes(), mut buf).unwrap()
        buf[156] = tf
        let mut c = compute_checksum(buf[0usize..512usize]).unwrap()
        for k in 0usize..6usize {{ buf[153usize - k] = 48u8 + ((c & 7u32).to_u8()); c = c >> 3u32 }}
        buf[154] = 0u8; buf[155] = 32u8
        assert parse_ustar_header(buf[0usize..512usize]).is_err()
    }}

    let _ = write_ustar_entry("passwd".as_bytes(), 420u32, "a".as_bytes(), mut buf).unwrap()
    let pfx = "../../etc".as_bytes()
    for i in 0usize..pfx.len() {{ buf[345usize + i] = pfx[i] }}
    let mut c2 = compute_checksum(buf[0usize..512usize]).unwrap()
    for k in 0usize..6usize {{ buf[153usize - k] = 48u8 + ((c2 & 7u32).to_u8()); c2 = c2 >> 3u32 }}
    buf[154] = 0u8; buf[155] = 32u8
    assert parse_ustar_header(buf[0usize..512usize]).is_err()
}}

test "markdown sanitizes obfuscated schemes and escapes single quotes" {{
    assert !is_safe_url("java\\tscript:alert(1)".as_bytes())
    assert !is_safe_url("java\\nscript:alert(1)".as_bytes())
    assert !is_safe_url("  JAVASCRIPT:alert(1)".as_bytes())
    let ctrl: [u8; 18] = [1u8, 106u8, 97u8, 118u8, 97u8, 115u8, 99u8, 114u8, 105u8, 112u8, 116u8, 58u8, 97u8, 108u8, 101u8, 114u8, 116u8, 41u8]
    assert !is_safe_url(ctrl)
    assert !is_safe_url("data:text/html,<script>".as_bytes())
    assert is_safe_url("https://example.org/docs".as_bytes())
    let mut out: [u8; 128] = [0u8; 128]
    let n = render_markdown_html("it's <ok>".as_bytes(), mut out).unwrap()
    assert eq_b(out[0usize..n], "<p>it&#39;s &lt;ok&gt;</p>".as_bytes())
}}

test "template nested if and html escaping" {{
    let mut out: [u8; 128] = [0u8; 128]
    let nested: [u8; 34] = [
        123u8, 123u8, 35u8, 105u8, 102u8, 32u8, 97u8, 125u8, 125u8,
        123u8, 123u8, 35u8, 105u8, 102u8, 32u8, 98u8, 125u8, 125u8,
        73u8,
        123u8, 123u8, 47u8, 105u8, 102u8, 125u8, 125u8,
        79u8,
        123u8, 123u8, 47u8, 105u8, 102u8, 125u8, 125u8,
    ]
    let n = render_template(nested, "a".as_bytes(), "1".as_bytes(), "b".as_bytes(), "1".as_bytes(), mut out).unwrap()
    assert eq_b(out[0usize..n], "IO".as_bytes())
    let var_a: [u8; 5] = [123u8, 123u8, 97u8, 125u8, 125u8]
    let n2 = render_template(var_a, "a".as_bytes(), "<script>'x'</script>".as_bytes(), "".as_bytes(), "".as_bytes(), mut out).unwrap()
    assert eq_b(out[0usize..n2], "&lt;script&gt;&#39;x&#39;&lt;/script&gt;".as_bytes())
}}

test "decimal handles i64 min, scale bounds, overflow, rounding, and allocation" {{
    let min_i64 = -9223372036854775807i64 - 1i64
    let mut buf: [u8; 64] = [0u8; 64]
    assert format_decimal(min_i64, 2u8, mut buf).is_ok()
    assert format_decimal(1i64, 32u8, mut buf).is_err()
    assert parse_decimal("9223372036854775808".as_bytes(), 0u8).is_err()
    assert parse_decimal("-9223372036854775808".as_bytes(), 0u8).unwrap() == min_i64
    assert div_round_half_even(1i64, min_i64).unwrap() == 0i64
    assert div_round_half_even(min_i64, -1i64).is_err()
    assert div_round_half_even(5i64, 2i64).unwrap() == 2i64
    assert div_round_half_even(7i64, 2i64).unwrap() == 4i64
    let mut parts: [i64; 3] = [0i64; 3]
    let sum = money_allocate(Money {{ units: 100i64, scale: 2u8, currency: 840u32 }}, mut parts).unwrap()
    assert sum == 100i64
}}

test "datetime leap years, epoch, offsets, regex linear redos, xml overflow" {{
    assert is_leap_year(2000i32) && !is_leap_year(1900i32) && is_leap_year(2024i32) && !is_leap_year(2023i32)
    assert parse_rfc3339("1900-02-29T00:00:00Z".as_bytes()).is_err()
    assert parse_rfc3339("2023-02-29T00:00:00Z".as_bytes()).is_err()
    assert to_unix_seconds(parse_rfc3339("1970-01-01T00:00:00Z".as_bytes()).unwrap()).unwrap() == 0i64
    assert to_unix_seconds(parse_rfc3339("1970-01-01T02:00:00+02:00".as_bytes()).unwrap()).unwrap() == 0i64
    let r = compile_regex("^(a+)+b$".as_bytes()).unwrap()
    assert !nfa_is_match(r, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaac".as_bytes())
    assert compile_regex("(unclosed".as_bytes()).is_err()
    let mut xout: [u8; 16] = [0u8; 16]
    assert decode_entities("&#x100000000;".as_bytes(), mut xout).is_err()
}}
""",
                encoding="utf-8",
            )
            t0 = time.perf_counter()
            res = subprocess.run(
                [str(slime_bin), "test", str(root), "--offline", "--no-record"],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                timeout=30,
                check=False,
            )
            elapsed = time.perf_counter() - t0
            self.assertEqual(res.returncode, 0, f"{res.stdout}\n{res.stderr}")
            self.assertLess(elapsed, 10.0)


if __name__ == "__main__":
    unittest.main()
