use std::env;
use std::time::Instant;

fn heap_push(heap: &mut Vec<u64>, val: u64) {
    let mut i = heap.len();
    heap.push(val);
    while i > 0 {
        let p = (i - 1) / 2;
        if heap[i] < heap[p] {
            heap.swap(i, p);
            i = p;
        } else {
            break;
        }
    }
}

fn heap_pop(heap: &mut Vec<u64>) -> u64 {
    let top = heap[0];
    let last = heap.len() - 1;
    heap[0] = heap[last];
    heap.pop();
    let len = heap.len();
    let mut i = 0;
    loop {
        let l = i * 2 + 1;
        if l >= len {
            break;
        }
        let r = l + 1;
        let best = if r < len && heap[r] < heap[l] { r } else { l };
        if heap[best] < heap[i] {
            heap.swap(i, best);
            i = best;
        } else {
            break;
        }
    }
    top
}

fn main() {
    let n: usize = env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(8_000);
    let t0 = Instant::now();
    let mut to = Vec::with_capacity(n * 4);
    let mut wt = Vec::with_capacity(n * 4);
    let mut rng: u32 = 42_424_242;
    for i in 0..n {
        for k in 0..4u32 {
            rng ^= rng.wrapping_shl(13);
            rng ^= rng.wrapping_shr(17);
            rng ^= rng.wrapping_shl(5);
            let dst = if k == 0 { (i as u32 + 1) % n as u32 } else { rng % n as u32 };
            let w = (rng & 63) + 1;
            to.push(dst);
            wt.push(w);
        }
    }
    let inf: u64 = 1_000_000_000;
    let mut dist = vec![inf; n];
    let mut heap = Vec::with_capacity(n * 2);
    let setup_ns = t0.elapsed().as_nanos() as u64;
    let t1 = Instant::now();
    let mut chk: u64 = 0;
    for run in 0..4u32 {
        dist.fill(inf);
        heap.clear();
        let src = ((run * 97) % n as u32) as usize;
        dist[src] = 0;
        heap_push(&mut heap, src as u64);
        while !heap.is_empty() {
            let entry = heap_pop(&mut heap);
            let d = entry >> 20;
            let u = (entry & 1_048_575) as usize;
            if d > dist[u] {
                continue;
            }
            let base = u * 4;
            for k in 0..4 {
                let v = to[base + k] as usize;
                let nd = d + wt[base + k] as u64;
                if nd < dist[v] {
                    dist[v] = nd;
                    heap_push(&mut heap, (nd << 20) | v as u64);
                }
            }
        }
        for i in 0..n {
            chk = chk.wrapping_mul(31).wrapping_add(dist[i]);
        }
    }
    let steady_ns = t1.elapsed().as_nanos() as u64;
    println!("{chk},{setup_ns},{steady_ns}");
}
