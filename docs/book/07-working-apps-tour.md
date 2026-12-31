# 7. Tour of working applications in this repository

Rather than stopping at toy snippets, every concept in Slime shows up in working offline applications and packages in this tree.

| Area | Path | What it teaches | Verify locally |
| --- | --- | --- | --- |
| Minimal numeric entry | `examples/01_hello_math.slime` | Pure functions, `test`, multi-engine parity | `slime test examples/01_hello_math.slime` |
| Durable replayable service | `apps/slime_shop` | Explicit capabilities, SQLite durability, `record.toml`, `order.contract` | `slime check apps/slime_shop --offline` |
| Browser CPU + GPU physics | `apps/fluid` | Shared `@cpu_gpu` kernel, resident GPU buffers, offline HTML budget | `node apps/fluid/verify.mjs` |
| Spatial compute & replay | `apps/dispatch` | `SLMDEVR1` device replay check, odd-tile slicing | `node apps/dispatch/compute/device-replay-check.mjs <case>` |
| Native observability relay | `apps/relay` | Streaming sockets, redaction fail-closed guards | `node apps/relay/verify.mjs` |
| Scientific tensors | `packages/tensor` | Strided views, SI units, explicit vendor routes (zero silent fallback) | `slime test packages/tensor/tests --backend vm` |
| On-device inference & stencil | `packages/edge_science` | Pinned fixtures, NHWC/NCHW conversion, error quantiles, memory ledger | `slime test packages/edge_science/tests --backend jit` |

## Pattern 1: Explicit numeric error & policy separation

Production numeric code separates **data movement** from **numerical error** and fails closed when a caller asks for a route or precision that the executor does not support:

```slime,run
@copy
pub enum Route {
    Scalar,
    VendorGpu,
}

@copy
pub enum RouteErr {
    Unavailable,
}

fn select_cpu_route(requested: Route) -> Result<Route, RouteErr> {
    match requested {
        .Scalar => Ok(.Scalar),
        .VendorGpu => Err(.Unavailable),
    }
}

test "explicit vendor route never silently falls back" {
    assert select_cpu_route(.Scalar).is_ok()
    assert select_cpu_route(.VendorGpu).is_err()
}
```

## Pattern 2: Sentinel-padded strided layout indexing

Just like `packages/edge_science/src/layout_conv.slime` and `bench/v010/x09`, always verify strides explicitly before indexing so padding bytes are never read:

```slime,run
fn read_strided_row_sum(buf: [f32], rows: usize, cols: usize, row_pitch: usize, col_step: usize) -> Option<f32> {
    if cols == 0usize || col_step == 0usize {
        return None
    }
    let min_pitch = (cols - 1usize) * col_step + 1usize
    if row_pitch < min_pitch || buf.len() < rows * row_pitch {
        return None
    }
    let mut sum = 0.0f32
    let mut y = 0usize
    while y < rows {
        let mut x = 0usize
        while x < cols {
            sum = sum + buf[y * row_pitch + x * col_step]
            x += 1usize
        }
        y += 1usize
    }
    Some(sum)
}

test "strided read ignores sentinel padding" {
    let data = [1.0f32, -999.0f32, 2.0f32, -999.0f32, 3.0f32, -999.0f32, 4.0f32, -999.0f32]
    assert read_strided_row_sum(data, 2usize, 2usize, 4usize, 2usize).unwrap() == 10.0f32
    assert read_strided_row_sum(data, 2usize, 2usize, 2usize, 2usize).is_none()
}
```

## Pattern 3: Memory reclamation ledger

Track live bytes and handle counts explicitly around staging buffers so leaks fail immediately in tests:

```slime,run
@copy
struct Ledger {
    live_bytes: u64,
    allocs: u64,
    frees: u64,
}

impl Ledger {
    fn alloc(mut self, bytes: u64) -> Ledger {
        self.live_bytes = self.live_bytes + bytes
        self.allocs = self.allocs + 1u64
        self
    }

    fn release(mut self, bytes: u64) -> Result<Ledger, u32> {
        if bytes > self.live_bytes || self.frees >= self.allocs {
            return Err(1u32)
        }
        self.live_bytes = self.live_bytes - bytes
        self.frees = self.frees + 1u64
        Ok(self)
    }

    fn is_clean(self) -> bool {
        self.live_bytes == 0u64 && self.allocs == self.frees
    }
}

test "ledger catches leaks and over-free" {
    let mut l = Ledger { live_bytes: 0u64, allocs: 0u64, frees: 0u64 }
    l = l.alloc(256u64)
    assert !l.is_clean()
    assert l.release(512u64).is_err()
    l = l.release(256u64).unwrap()
    assert l.is_clean()
}
```

## Exercise

Pick one package from the table above (`packages/tensor` or `packages/edge_science`), run `slime check` and `slime test --backend vm` and `--backend jit`, then add a negative test asserting an out-of-bounds stride fails cleanly.
