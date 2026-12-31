//! Safe `#![forbid(unsafe_code)]` Rust application proving F03 component swap:
//! switches between the generated Slime `dispatch_live` Rust cartridge and the
//! prior pure-Rust implementation via configuration without rewriting application logic.

#![forbid(unsafe_code)]

use dispatch_live_rs::{fixture_query_at, fixture_query_top8};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Top8 {
    ids: Vec<u32>,
    dists: Vec<u32>,
}

trait DispatchComponent {
    fn name(&self) -> &'static str;
    fn query_fixture_top8(&self, seed: u64, count: u32) -> Top8;
}

struct GeneratedSlimeComponent;

impl DispatchComponent for GeneratedSlimeComponent {
    fn name(&self) -> &'static str {
        "slime_generated"
    }

    fn query_fixture_top8(&self, seed: u64, count: u32) -> Top8 {
        let q = fixture_query_at(seed, count, 0);
        let top = fixture_query_top8(seed, count, q.x, q.y, q.radius);
        let n = top.count as usize;
        Top8 {
            ids: top.ids[..n].to_vec(),
            dists: top.distances[..n].to_vec(),
        }
    }
}

struct PriorRustComponent;

impl PriorRustComponent {
    fn splitmix_next(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

impl DispatchComponent for PriorRustComponent {
    fn name(&self) -> &'static str {
        "prior_rust"
    }

    fn query_fixture_top8(&self, seed: u64, count: u32) -> Top8 {
        let mut st = seed;
        let mut locs = Vec::with_capacity(count as usize);
        for id in 0..count {
            let a = Self::splitmix_next(&mut st);
            let b = Self::splitmix_next(&mut st);
            let c = Self::splitmix_next(&mut st);
            locs.push((
                id,
                (a % 32768) as u32,
                (b % 32768) as u32,
                (c % 4) as u32,
                ((c >> 8) & 1) as u32,
            ));
        }
        let qx = (Self::splitmix_next(&mut st) % 32768) as u32;
        let qy = (Self::splitmix_next(&mut st) % 32768) as u32;
        let r = (Self::splitmix_next(&mut st) % 65536) as u32;
        let r2 = r.wrapping_mul(r);
        let mut eligible: Vec<(u32, u32)> = locs
            .into_iter()
            .filter_map(|(id, x, y, cap, closed)| {
                let dx = x.abs_diff(qx);
                let dy = y.abs_diff(qy);
                let d2 = dx * dx + dy * dy;
                (closed == 0 && cap > 0 && d2 <= r2).then_some((d2, id))
            })
            .collect();
        eligible.sort_unstable();
        eligible.truncate(8);
        Top8 {
            ids: eligible.iter().map(|&(_, id)| id).collect(),
            dists: eligible.iter().map(|&(d, _)| d).collect(),
        }
    }
}

// Application logic: completely unchanged regardless of which component is active.
fn run_app(component: &dyn DispatchComponent, cases: &[(u64, u32)]) -> Vec<Top8> {
    let results: Vec<Top8> = cases
        .iter()
        .map(|&(seed, count)| component.query_fixture_top8(seed, count))
        .collect();
    println!("component={} cases={}", component.name(), results.len());
    results
}

fn main() {
    let cases = [
        (0u64, 0u32),
        (1, 1),
        (7, 7),
        (17, 17),
        (100_003, 100_003),
        (1_048_579, 1_048_579),
    ];
    let slime_out = run_app(&GeneratedSlimeComponent, &cases);
    let prior_out = run_app(&PriorRustComponent, &cases);
    assert_eq!(slime_out, prior_out, "swap back to prior Rust component diverged!");
    let flagship = &slime_out[slime_out.len() - 1];
    println!(
        "F03_RUST_SWAP_OK flagship_ids={:?} flagship_dists={:?}",
        flagship.ids, flagship.dists
    );
}
