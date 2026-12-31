use std::env;
use std::time::Instant;

#[derive(Clone, Copy)]
struct Order {
    qty: i64,
    unit_cents: i64,
    tier: i64,
    cancelled: u32,
}

fn eval_order(o: Order) -> i64 {
    if o.cancelled != 0 || o.qty <= 0 || o.unit_cents <= 0 {
        return 0;
    }
    let sub = o.qty * o.unit_cents;
    let disc = if o.qty >= 100 {
        sub / 20
    } else if o.tier >= 2 {
        sub / 40
    } else {
        0
    };
    let net = sub - disc;
    let fee = if net < 5000 { 150 } else { net / 50 };
    let tax = (net * 7) / 100;
    let total = net + fee + tax;
    if total > 100_000_000 { -1 } else { total }
}

fn main() {
    let n: usize = env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(32_000);
    let t0 = Instant::now();
    let mut orders = Vec::with_capacity(n);
    let mut rng: u32 = 314_159_265;
    for _ in 0..n {
        rng ^= rng.wrapping_shl(13);
        rng ^= rng.wrapping_shr(17);
        rng ^= rng.wrapping_shl(5);
        orders.push(Order {
            qty: ((rng & 255) + 1) as i64,
            unit_cents: (((rng >> 8) & 4095) + 50) as i64,
            tier: ((rng >> 20) & 3) as i64,
            cancelled: if (rng & 31) == 0 { 1 } else { 0 },
        });
    }
    let setup_ns = t0.elapsed().as_nanos() as u64;
    let t1 = Instant::now();
    let mut chk: i64 = 0;
    for _ in 0..32 {
        for i in 0..orders.len() {
            chk = chk.wrapping_mul(31).wrapping_add(eval_order(orders[i]));
        }
    }
    let steady_ns = t1.elapsed().as_nanos() as u64;
    println!("{chk},{setup_ns},{steady_ns}");
}
