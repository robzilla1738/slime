//! Comprehensive benchmark comparing serial scalar latency of `slime-math` vs system `libm`.
//! Also supports `--dump-vectors <dir>` for independent GMP oracle verification.

use std::env;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::time::Instant;

const N: usize = 2_000_000;

fn bench_f32<F: Fn(f32, f32) -> f32>(xf: &[f32; 1024], yf: &[f32; 1024], f: F) -> f64 {
    let mut dep = 0u32;
    let t0 = Instant::now();
    for i in 0..N {
        let idx = (i + (dep as usize & 7)) & 1023;
        let r = f(xf[idx], yf[idx]);
        dep ^= r.to_bits();
    }
    let dt = t0.elapsed().as_nanos() as f64 / N as f64;
    std::hint::black_box(dep);
    dt
}

fn bench_f64<F: Fn(f64, f64) -> f64>(xd: &[f64; 1024], yd: &[f64; 1024], f: F) -> f64 {
    let mut dep = 0u64;
    let t0 = Instant::now();
    for i in 0..N {
        let idx = (i + (dep as usize & 7)) & 1023;
        let r = f(xd[idx], yd[idx]);
        dep ^= r.to_bits();
    }
    let dt = t0.elapsed().as_nanos() as f64 / N as f64;
    std::hint::black_box(dep);
    dt
}

fn row(name: &str, libm_ns: f64, slime_ns: f64, sum: &mut f64, cnt: &mut usize) {
    let ratio = slime_ns / libm_ns;
    *sum += ratio;
    *cnt += 1;
    println!(
        "{name:<8} | libm {libm_ns:6.2} ns | slime {slime_ns:6.2} ns | ratio {ratio:.2}x"
    );
}

fn xorshift64(s: &mut u64) -> u64 {
    let mut x = *s;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *s = x;
    x
}

fn dump_vectors(path: &str) -> std::io::Result<()> {
    let mut w = BufWriter::new(File::create(path)?);
    let mut rng = 0xdead_beef_cafe_babeu64;
    // Dump 2000 stratified + tricky f64 cases and 2000 f32 cases per function.
    // Format: OP_NAME x_bits y_bits z_bits slime_bits
    let special_f64: &[f64] = &[
        0.0, -0.0, 1.0, -1.0, 0.5, -0.5, 2.0, 0.25, 3.0, -3.0, 10.0, 0.1,
        1e-12, 1e-8, 1e-5, 1e-4, 1e-3, 0.9999999999999999, 1.0000000000000002,
        core::f64::consts::FRAC_PI_2, core::f64::consts::PI, 100.0, 1000.0, 1024.0, 1025.0,
        1e6, 1e20, 1e100, 1e300, f64::MAX, f64::MIN_POSITIVE, f64::from_bits(1),
        f64::from_bits(0x000f_ffff_ffff_ffff), 709.782712893384, -708.3964185322641,
        -745.1332191019412,
    ];
    for &x in special_f64 {
        writeln!(w, "sin {:016x} 0 0 {:016x}", x.to_bits(), slime_math::sin(x).to_bits())?;
        writeln!(w, "cos {:016x} 0 0 {:016x}", x.to_bits(), slime_math::cos(x).to_bits())?;
        writeln!(w, "tan {:016x} 0 0 {:016x}", x.to_bits(), slime_math::tan(x).to_bits())?;
        writeln!(w, "exp {:016x} 0 0 {:016x}", x.to_bits(), slime_math::exp(x).to_bits())?;
        writeln!(w, "atan {:016x} 0 0 {:016x}", x.to_bits(), slime_math::atan(x).to_bits())?;
        if x > 0.0 {
            writeln!(w, "log {:016x} 0 0 {:016x}", x.to_bits(), slime_math::log(x).to_bits())?;
            writeln!(w, "log2 {:016x} 0 0 {:016x}", x.to_bits(), slime_math::log2(x).to_bits())?;
        }
        if x.abs() <= 1.0 {
            writeln!(w, "asin {:016x} 0 0 {:016x}", x.to_bits(), slime_math::asin(x).to_bits())?;
            writeln!(w, "acos {:016x} 0 0 {:016x}", x.to_bits(), slime_math::acos(x).to_bits())?;
        }
    }
    for i in 0..4000 {
        let u = (xorshift64(&mut rng) >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
        let u2 = (xorshift64(&mut rng) >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
        let e = (i % 41) - 20;
        let x_pos = (0.5 + u) * 2.0f64.powi(e);
        let x_sig = if (i & 1) == 0 { x_pos } else { -x_pos };
        let x_unit = u * 2.0 - 1.0;
        let x_exp = (u * 2.0 - 1.0) * 700.0;
        let y_pos = (0.5 + u2) * 4.0;
        writeln!(w, "sin {:016x} 0 0 {:016x}", x_sig.to_bits(), slime_math::sin(x_sig).to_bits())?;
        writeln!(w, "cos {:016x} 0 0 {:016x}", x_sig.to_bits(), slime_math::cos(x_sig).to_bits())?;
        writeln!(w, "tan {:016x} 0 0 {:016x}", x_sig.to_bits(), slime_math::tan(x_sig).to_bits())?;
        writeln!(w, "exp {:016x} 0 0 {:016x}", x_exp.to_bits(), slime_math::exp(x_exp).to_bits())?;
        writeln!(w, "log {:016x} 0 0 {:016x}", x_pos.to_bits(), slime_math::log(x_pos).to_bits())?;
        writeln!(w, "log2 {:016x} 0 0 {:016x}", x_pos.to_bits(), slime_math::log2(x_pos).to_bits())?;
        writeln!(w, "atan {:016x} 0 0 {:016x}", x_sig.to_bits(), slime_math::atan(x_sig).to_bits())?;
        writeln!(w, "asin {:016x} 0 0 {:016x}", x_unit.to_bits(), slime_math::asin(x_unit).to_bits())?;
        writeln!(w, "acos {:016x} 0 0 {:016x}", x_unit.to_bits(), slime_math::acos(x_unit).to_bits())?;
        writeln!(w, "atan2 {:016x} {:016x} 0 {:016x}", x_sig.to_bits(), y_pos.to_bits(), slime_math::atan2(x_sig, y_pos).to_bits())?;
        let px = 0.1 + u * 8.0;
        let py = (u2 * 2.0 - 1.0) * 12.0;
        writeln!(w, "pow {:016x} {:016x} 0 {:016x}", px.to_bits(), py.to_bits(), slime_math::pow(px, py).to_bits())?;
    }
    w.flush()
}

fn main() -> std::io::Result<()> {
    let args: Vec<String> = env::args().collect();
    if args.len() == 3 && args[1] == "--dump-vectors" {
        return dump_vectors(&args[2]);
    }
    let mut xd = [0.0f64; 1024];
    let mut yd = [0.0f64; 1024];
    let mut xf = [0.0f32; 1024];
    let mut yf = [0.0f32; 1024];
    for i in 0..1024 {
        let t = 0.1 + 0.85 * (i as f64 / 1024.0);
        xd[i] = t;
        yd[i] = 0.3 + 1.7 * (((i * 37) & 1023) as f64 / 1024.0);
        xf[i] = xd[i] as f32;
        yf[i] = yd[i] as f32;
    }
    let mut sum32 = 0.0;
    let mut cnt32 = 0usize;
    let mut sum64 = 0.0;
    let mut cnt64 = 0usize;
    row("sinf", bench_f32(&xf, &yf, |x, _| x.sin()), bench_f32(&xf, &yf, |x, _| slime_math::sinf(x)), &mut sum32, &mut cnt32);
    row("cosf", bench_f32(&xf, &yf, |x, _| x.cos()), bench_f32(&xf, &yf, |x, _| slime_math::cosf(x)), &mut sum32, &mut cnt32);
    row("tanf", bench_f32(&xf, &yf, |x, _| x.tan()), bench_f32(&xf, &yf, |x, _| slime_math::tanf(x)), &mut sum32, &mut cnt32);
    row("asinf", bench_f32(&xf, &yf, |x, _| x.asin()), bench_f32(&xf, &yf, |x, _| slime_math::asinf(x)), &mut sum32, &mut cnt32);
    row("acosf", bench_f32(&xf, &yf, |x, _| x.acos()), bench_f32(&xf, &yf, |x, _| slime_math::acosf(x)), &mut sum32, &mut cnt32);
    row("atanf", bench_f32(&xf, &yf, |x, _| x.atan()), bench_f32(&xf, &yf, |x, _| slime_math::atanf(x)), &mut sum32, &mut cnt32);
    row("atan2f", bench_f32(&xf, &yf, |x, y| x.atan2(y)), bench_f32(&xf, &yf, slime_math::atan2f), &mut sum32, &mut cnt32);
    row("expf", bench_f32(&xf, &yf, |x, _| x.exp()), bench_f32(&xf, &yf, |x, _| slime_math::expf(x)), &mut sum32, &mut cnt32);
    row("logf", bench_f32(&xf, &yf, |x, _| x.ln()), bench_f32(&xf, &yf, |x, _| slime_math::logf(x)), &mut sum32, &mut cnt32);
    row("log2f", bench_f32(&xf, &yf, |x, _| x.log2()), bench_f32(&xf, &yf, |x, _| slime_math::log2f(x)), &mut sum32, &mut cnt32);
    row("powf", bench_f32(&xf, &yf, |x, y| x.powf(y)), bench_f32(&xf, &yf, slime_math::powf), &mut sum32, &mut cnt32);
    row("sqrtf", bench_f32(&xf, &yf, |x, _| x.sqrt()), bench_f32(&xf, &yf, |x, _| slime_math::sqrtf(x)), &mut sum32, &mut cnt32);
    row("fmaf", bench_f32(&xf, &yf, |x, y| x.mul_add(y, 0.25)), bench_f32(&xf, &yf, |x, y| slime_math::fmaf(x, y, 0.25)), &mut sum32, &mut cnt32);

    row("sin", bench_f64(&xd, &yd, |x, _| x.sin()), bench_f64(&xd, &yd, |x, _| slime_math::sin(x)), &mut sum64, &mut cnt64);
    row("cos", bench_f64(&xd, &yd, |x, _| x.cos()), bench_f64(&xd, &yd, |x, _| slime_math::cos(x)), &mut sum64, &mut cnt64);
    row("tan", bench_f64(&xd, &yd, |x, _| x.tan()), bench_f64(&xd, &yd, |x, _| slime_math::tan(x)), &mut sum64, &mut cnt64);
    row("asin", bench_f64(&xd, &yd, |x, _| x.asin()), bench_f64(&xd, &yd, |x, _| slime_math::asin(x)), &mut sum64, &mut cnt64);
    row("acos", bench_f64(&xd, &yd, |x, _| x.acos()), bench_f64(&xd, &yd, |x, _| slime_math::acos(x)), &mut sum64, &mut cnt64);
    row("atan", bench_f64(&xd, &yd, |x, _| x.atan()), bench_f64(&xd, &yd, |x, _| slime_math::atan(x)), &mut sum64, &mut cnt64);
    row("atan2", bench_f64(&xd, &yd, |x, y| x.atan2(y)), bench_f64(&xd, &yd, slime_math::atan2), &mut sum64, &mut cnt64);
    row("exp", bench_f64(&xd, &yd, |x, _| x.exp()), bench_f64(&xd, &yd, |x, _| slime_math::exp(x)), &mut sum64, &mut cnt64);
    row("log", bench_f64(&xd, &yd, |x, _| x.ln()), bench_f64(&xd, &yd, |x, _| slime_math::log(x)), &mut sum64, &mut cnt64);
    row("log2", bench_f64(&xd, &yd, |x, _| x.log2()), bench_f64(&xd, &yd, |x, _| slime_math::log2(x)), &mut sum64, &mut cnt64);
    row("pow", bench_f64(&xd, &yd, |x, y| x.powf(y)), bench_f64(&xd, &yd, slime_math::pow), &mut sum64, &mut cnt64);
    row("sqrt", bench_f64(&xd, &yd, |x, _| x.sqrt()), bench_f64(&xd, &yd, |x, _| slime_math::sqrt(x)), &mut sum64, &mut cnt64);
    row("fma", bench_f64(&xd, &yd, |x, y| x.mul_add(y, 0.25)), bench_f64(&xd, &yd, |x, y| slime_math::fma(x, y, 0.25)), &mut sum64, &mut cnt64);
    println!("Mean f32 ratio: {:.2}x | Mean f64 ratio: {:.2}x | Overall mean: {:.2}x",
        sum32 / cnt32 as f64, sum64 / cnt64 as f64, (sum32 + sum64) / (cnt32 + cnt64) as f64);
    Ok(())
}
