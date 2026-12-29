//! Paired u32 sort reference using the same input generator and fingerprint.
use std::{env, hint::black_box, time::Instant};

fn main() {
    let mut args = env::args().skip(1);
    let op = args.next().unwrap();
    let n: usize = args.next().unwrap().parse().unwrap();
    let mut x: u32 = args.next().unwrap().parse().unwrap();
    let mut data = Vec::with_capacity(n);
    for _ in 0..n {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        data.push(x);
    }
    let data = black_box(&mut data);
    let elapsed = match op.as_str() {
        "stable" => {
            let start = Instant::now();
            data.sort_by(u32::cmp);
            start.elapsed()
        }
        "unstable" => {
            let start = Instant::now();
            data.sort_unstable();
            start.elapsed()
        }
        _ => panic!("unknown operation"),
    };
    assert_eq!(data.len(), n);
    assert!(data.is_sorted());
    let hash = data.iter().fold(14695981039346656037u64, |h, x| {
        (h ^ u64::from(*x)).wrapping_mul(1099511628211)
    });
    println!("{}\n{hash}", elapsed.as_nanos());
}
