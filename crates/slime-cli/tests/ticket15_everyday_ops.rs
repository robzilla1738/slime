//! Regression test for Ticket 15 everyday standard library operations across
//! `vm`, `jit`, and `native`, plus UTF-8 validation and `@gpu` math lowering.

use std::fs;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn everyday_ops_pass_on_vm_jit_and_native() {
    let src = r#"
use std.rand.{Rng}

fn main() -> i32 {
    // Lists / Vec
    let mut v: Vec<i32> = Vec.new()
    v.push(3)
    v.push(1)
    v.push(2)
    v.insert(1usize, 9)
    assert v.len() == 4usize && v[1usize] == 9
    v.reverse()
    assert v[0usize] == 2 && v[3usize] == 3
    v.truncate(3usize)
    assert v.len() == 3usize
    let mut extra: Vec<i32> = Vec.new()
    extra.push(1)
    extra.push(1)
    extra.push(5)
    v.extend(extra)
    assert v.len() == 6usize
    v.dedup()
    assert v.len() == 5usize
    assert v.min().unwrap_or(-1) == 1
    assert v.max().unwrap_or(-1) == 9
    let cs = v.chunks(2usize)
    assert cs.len() == 3usize && cs[0usize].len() == 2usize
    let ws = v.windows(2usize)
    assert ws.len() == 4usize && ws[0usize].len() == 2usize
    let drained = v.drain(1usize..3usize)
    assert drained.len() == 2usize && v.len() == 3usize
    let mut words: Vec<String> = Vec.new()
    words.push(String.from("a"))
    words.push(String.from("b"))
    words.push(String.from("c"))
    assert words.join(",").as_str() == "a,b,c"

    // Iterators
    let mut xs: Vec<i32> = Vec.new()
    for i in 1..5 { xs.push(i) }
    let mut ys: Vec<i32> = Vec.new()
    ys.push(10)
    ys.push(20)
    let mut esum = 0
    for (i, x) in ys.iter().enumerate() {
        esum += i.to_i32() + x
    }
    assert esum == 31
    let mut zsum = 0
    for (x, y) in xs.iter().zip(ys.iter()) {
        zsum += x * y
    }
    assert zsum == 50
    assert xs.iter().skip(2usize).sum() == 7
    assert xs.iter().take(2usize).sum() == 3
    let rxs: Vec<i32> = xs.iter().rev().collect()
    assert rxs[0usize] == 4 && rxs[3usize] == 1
    assert xs.iter().chain(ys.iter()).sum() == 40
    let fm: Vec<i32> = ys.iter().flat_map(|x| {
        let mut t: Vec<i32> = Vec.new()
        t.push(x)
        t.push(x + 1)
        t
    }).collect()
    assert fm.iter().sum() == 62
    assert xs.iter().find(|x| x > 2).unwrap_or(-1) == 3

    let mut pairs: Vec<(String, i32)> = Vec.new()
    pairs.push((String.from("a"), 10))
    pairs.push((String.from("b"), 20))
    let cm: Map<String, i32> = pairs.iter().collect()
    assert cm.get("b").unwrap_or(-1) == 20
    let mut dup: Vec<i32> = Vec.new()
    dup.push(1)
    dup.push(1)
    dup.push(2)
    let cset: Set<i32> = dup.iter().collect()
    assert cset.len() == 2usize && cset.contains(2)
    let mut parts: Vec<str> = Vec.new()
    parts.push("x")
    parts.push("y")
    let joined: String = parts.iter().collect()
    assert joined.as_str() == "xy"

    // Take the front element and leave the rest in order.
    let mut columns = "one,,three".split(",")
    let Some(first) = columns.next() else { return 1 }
    let Some(second) = columns.next() else { return 1 }
    assert first == "one" && second == ""
    assert columns.len() == 1usize && columns[0usize] == "three"
    assert columns.next().unwrap() == "three"
    assert columns.next().is_none()
    assert columns.next().is_none()

    let mut names: Vec<String> = Vec.new()
    names.push(String.from("a"))
    names.push(String.from("b"))
    let mut name = names.next().unwrap()
    name.push_str("!")
    assert name == "a!" && names.pop().unwrap() == "b"

    // Text + String.from_utf8 validation
    let mut ok_bytes: Vec<u8> = Vec.new()
    ok_bytes.push(104u8)
    ok_bytes.push(105u8)
    ok_bytes.push(0xc3u8)
    ok_bytes.push(0xa9u8)
    assert String.from_utf8(ok_bytes.as_slice()).unwrap().len() == 4usize
    let mut bad_bytes: Vec<u8> = Vec.new()
    bad_bytes.push(0xc0u8)
    bad_bytes.push(0xafu8)
    assert String.from_utf8(bad_bytes.as_slice()).is_err()
    let mut surr: Vec<u8> = Vec.new()
    surr.push(0xedu8)
    surr.push(0xa0u8)
    surr.push(0x80u8)
    assert String.from_utf8(surr.as_slice()).is_err()
    assert "  one\ttwo  three\n".split_whitespace().len() == 3usize
    assert "foobar".strip_prefix("foo") == Some("bar")
    assert "foobar".strip_suffix("bar") == Some("foo")
    assert "Hello".to_uppercase().as_str() == "HELLO"
    assert "Hello".to_lowercase().as_str() == "hello"
    assert "ab".repeat(3usize).as_str() == "ababab"
    assert "apple" < "banana" && "beta" >= "alpha" && "a" <= "a" && "z" > "a"
    assert "apple".cmp("banana") < 0 && "b".cmp("a") > 0 && "a".cmp("a") == 0

    // Maps (both `for (k, v)` and `keys`/`values` with String keys)
    let mut m: Map<String, i32> = Map.new()
    m.insert(String.from("a"), 1)
    m.insert(String.from("b"), 2)
    assert m.keys().len() == 2usize
    let vs = m.values()
    assert vs[0usize] + vs[1usize] == 3
    let mut msum = 0
    for (k, val) in m {
        let _ = k
        msum += val
    }
    assert msum == 3

    // Sets
    let mut sa: Set<i32> = Set.new()
    let _ = sa.insert(1)
    let _ = sa.insert(2)
    let mut sb: Set<i32> = Set.new()
    let _ = sb.insert(2)
    let _ = sb.insert(3)
    assert sa.union(sb).len() == 3usize
    assert sa.intersection(sb).len() == 1usize
    assert sa.difference(sb).len() == 1usize

    // Option & Result with borrowed `str` error type
    let o_none: Option<i32> = None
    let rb = match o_none.ok_or("err") {
        Ok(_) => "ok",
        Err(e) => e,
    }
    assert rb == "err"
    let r_ok: Result<i32, str> = Ok(7)
    assert r_ok.map(|x| x * 2).unwrap_or(-1) == 14
    let r_ok2: Result<i32, str> = Ok(7)
    assert r_ok2.and_then(|x| if x > 0 { Ok(x + 3) } else { Err("neg") }).unwrap_or(-1) == 10

    // Numbers & vectors
    let a = vec2(0.0f32, 0.0f32)
    let b = vec2(3.0f32, 4.0f32)
    assert b.length().round_i32() == 5 && length(b).round_i32() == 5
    assert a.distance(b).round_i32() == 5 && distance(a, b).round_i32() == 5
    assert (atan(1.0f32) * 1000.0f32).round_i32() == 785
    assert (1.0f32.atan() * 1000.0f32).round_i32() == 785
    assert (atan2(1.0f32, 1.0f32) * 1000.0f32).round_i32() == 785
    assert (1.0f32.atan2(1.0f32) * 1000.0f32).round_i32() == 785
    assert (asin(1.0f32) * 1000.0f32).round_i32() == 1571
    assert (1.0f32.asin() * 1000.0f32).round_i32() == 1571
    assert (acos(1.0f32) * 1000.0f32).round_i32() == 0
    assert (1.0f32.acos() * 1000.0f32).round_i32() == 0
    assert (log(1.0f32) * 1000.0f32).round_i32() == 0
    assert (1.0f32.log() * 1000.0f32).round_i32() == 0
    assert (fract(3.25f32) * 1000.0f32).round_i32() == 250
    assert (3.25f32.fract() * 1000.0f32).round_i32() == 250
    assert hypot(3.0f32, 4.0f32).round_i32() == 5
    assert 3.0f32.hypot(4.0f32).round_i32() == 5
    assert 2.pow(3u32) == 8
    assert 2.1f32.ceil_i32() == 3 && 2.9f32.floor_i32() == 2

    // IEEE-754 hypot edge cases
    let zero_f = 0.0f32
    let nan_f = zero_f / zero_f
    let inf_f = 1.0f32 / zero_f
    let h_nan_l = hypot(nan_f, 1.0f32)
    let h_nan_r = hypot(1.0f32, nan_f)
    assert h_nan_l != h_nan_l && h_nan_r != h_nan_r
    assert hypot(inf_f, inf_f) == inf_f
    assert hypot(inf_f, nan_f) == inf_f

    // Non-Copy Set<String>, Vec<String>.{extend,min,max}, and iterator zip/find/filter/flat_map
    let mut s1: Set<String> = Set.new()
    let _ = s1.insert(String.from("a"))
    let _ = s1.insert(String.from("b"))
    let mut s2: Set<String> = Set.new()
    let _ = s2.insert(String.from("b"))
    let _ = s2.insert(String.from("c"))
    let su = s1.union(s2)
    let si = s1.intersection(s2)
    let sd = s1.difference(s2)
    assert su.len() == 3usize && su.contains("c")
    assert si.len() == 1usize && si.contains("b")
    assert sd.len() == 1usize && sd.contains("a")

    let mut sv1: Vec<String> = Vec.new()
    sv1.push(String.from("pear"))
    sv1.push(String.from("apple"))
    let mut sv2: Vec<String> = Vec.new()
    sv2.push(String.from("fig"))
    sv1.extend(sv2)
    assert sv1.len() == 3usize && sv1[2usize].as_str() == "fig"
    assert sv1.min().unwrap().as_str() == "apple"
    assert sv1.max().unwrap().as_str() == "pear"

    let mut zs = 0usize
    for (p, q) in sv1.iter().zip(sv1.iter()) {
        zs += p.len() + q.len()
    }
    assert zs == 24usize
    assert sv1.iter().find(|s| s.as_str() == "fig").unwrap().as_str() == "fig"
    assert sv1.iter().filter(|s| s.len() >= 4usize).count() == 2usize
    let mut cz = 0
    for (p, q) in xs.iter().filter(|n| n > 1).zip(ys.iter()) {
        cz += p * q
    }
    assert cz == 80
    let fme = sv1.iter().flat_map(|s| {
        let mut t: Vec<String> = Vec.new()
        t.push(s.clone())
        t.push(String.from("z"))
        t
    }).take(1usize).count()
    assert fme == 1usize

    // std.rand.Rng
    let mut rng = Rng.seed(42u32)
    let u = rng.next_u32()
    let _ = rng.next_u64()
    let _ = rng.next_i32()
    let _ = rng.next_bool()
    let f = rng.next_f32()
    let fd = rng.next_f64()
    let ri = rng.range_i32(10, 20)
    assert u != 0u32 && f >= 0.0f32 && f < 1.0f32 && fd >= 0.0f64 && fd < 1.0f64 && ri >= 10 && ri < 20
    0
}
"#;
    let dir = std::env::temp_dir().join("slime_t15_ops");
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write test");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&path)
            .args(["--backend", backend])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "backend {backend} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gpu_math_supports_atan_length_distance_and_hypot() {
    let src = r#"
@gpu(compute)
fn k() {
    let a = vec2(0.0f32, 0.0f32)
    let b = vec2(3.0f32, 4.0f32)
    let _ = atan(1.0f32) + length(b) + distance(a, b) + hypot(3.0f32, 4.0f32)
}
"#;
    let dir = std::env::temp_dir().join("slime_t15_gpu");
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("shader.slime");
    fs::write(&path, src).expect("write shader");
    let out = Command::new(slime_bin())
        .args(["check"])
        .arg(&path)
        .output()
        .expect("check shader");
    assert!(
        out.status.success(),
        "gpu check failed:\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn flat_map_rejects_iter_return_cleanly() {
    let src = r#"
fn main() {
    let mut v: Vec<Vec<i32>> = Vec.new()
    let mut inner: Vec<i32> = Vec.new()
    inner.push(1)
    v.push(inner)
    let _ = v.iter().flat_map(|x| x.iter()).collect()
}
"#;
    let dir = std::env::temp_dir().join("slime_t15_flat_map_neg");
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write neg test");
    let out = Command::new(slime_bin())
        .args(["check"])
        .arg(&path)
        .output()
        .expect("check neg test");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && stderr.contains("E0301"),
        "expected E0301, got status={:?}\nstderr:\n{stderr}",
        out.status.code()
    );
    let _ = fs::remove_dir_all(&dir);
}
